//! Save data in the browser's IndexedDB (the web worker): database `sg0`, object store
//! `saves`, one `Uint8Array` per blob under its [`Key`]'s name. IndexedDB only answers later,
//! so jobs run as local futures and their results wait for [`SaveStore::poll`].

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use anyhow::{Result, anyhow};
use impacto_vm::save::SaveTime;
use js_sys::{Array, Promise, Uint8Array};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{IdbDatabase, IdbRequest, IdbTransaction, IdbTransactionMode, WorkerGlobalScope};

use crate::storage::{Done, Job, Key, SaveStore};

const DATABASE: &str = "sg0";
const VERSION: u32 = 1;
const STORE: &str = "saves";

#[derive(Default)]
pub struct IdbStore {
    /// Opened by the first job, then kept. Shared with the jobs in flight, which run on
    /// this same thread.
    db: Rc<RefCell<Option<IdbDatabase>>>,
    done: Rc<RefCell<VecDeque<Done>>>,
}

impl SaveStore for IdbStore {
    fn start(&mut self, job: Job) {
        let (db, done) = (Rc::clone(&self.db), Rc::clone(&self.done));
        wasm_bindgen_futures::spawn_local(async move {
            let result = run(&db, job).await;
            done.borrow_mut().push_back(result);
        });
    }

    fn poll(&mut self) -> Option<Done> {
        self.done.borrow_mut().pop_front()
    }

    fn now(&self) -> SaveTime {
        let date = js_sys::Date::new_0();
        // The browser keeps these in range (month 0 to 11, hour below 24...).
        let byte = |v: u32| u8::try_from(v).unwrap_or(u8::MAX);
        SaveTime {
            year: u16::try_from(date.get_full_year()).unwrap_or(u16::MAX),
            // getMonth counts from 0, the game's month from 1.
            month: byte(date.get_month() + 1),
            day: byte(date.get_date()),
            hour: byte(date.get_hours()),
            minute: byte(date.get_minutes()),
            second: byte(date.get_seconds()),
        }
    }
}

async fn run(db: &RefCell<Option<IdbDatabase>>, job: Job) -> Done {
    let db = match open(db).await {
        Ok(db) => db,
        Err(error) => {
            return match job {
                Job::Probe => Done::Probe(Err(error)),
                Job::Read => Done::Read(Err(error)),
                Job::Write(_) => Done::Write(Err(error)),
                Job::Keep(_) => Done::Kept(Err(error)),
            };
        }
    };
    match job {
        Job::Probe => Done::Probe(probe(&db).await),
        Job::Read => Done::Read(read(&db).await),
        Job::Write(blobs) => Done::Write(write(&db, blobs).await),
        Job::Keep(blobs) => Done::Kept(write(&db, blobs).await),
    }
}

/// The database, opened (and created, the first time) by the first job.
async fn open(cell: &RefCell<Option<IdbDatabase>>) -> Result<IdbDatabase> {
    if let Some(db) = &*cell.borrow() {
        return Ok(db.clone());
    }
    let factory = js_sys::global()
        .unchecked_into::<WorkerGlobalScope>()
        .indexed_db()
        .map_err(js)?
        .ok_or_else(|| anyhow!("this browser has no IndexedDB"))?;
    let request = factory.open_with_u32(DATABASE, VERSION).map_err(js)?;
    // Runs inside the open, before it succeeds, when the database is new.
    let upgrading = request.clone();
    let upgrade = Closure::<dyn FnMut()>::new(move || {
        let created = upgrading.result().and_then(|db| {
            db.unchecked_into::<IdbDatabase>()
                .create_object_store(STORE)
        });
        if let Err(error) = created {
            tracing::warn!("cannot create the save store: {error:?}");
        }
    });
    request.set_onupgradeneeded(Some(upgrade.as_ref().unchecked_ref()));
    let opened = finished(&request).await;
    request.set_onupgradeneeded(None);
    drop(upgrade);
    opened?;
    let db: IdbDatabase = request.result().map_err(js)?.unchecked_into();
    *cell.borrow_mut() = Some(db.clone());
    Ok(db)
}

async fn probe(db: &IdbDatabase) -> Result<bool> {
    let store = db
        .transaction_with_str(STORE)
        .and_then(|tx| tx.object_store(STORE))
        .map_err(js)?;
    let request = store
        .count_with_key(&Key::System.to_string().into())
        .map_err(js)?;
    finished(&request).await?;
    let count = request.result().map_err(js)?.as_f64().unwrap_or(0.0);
    Ok(count > 0.0)
}

async fn read(db: &IdbDatabase) -> Result<Vec<(Key, Vec<u8>)>> {
    let store = db
        .transaction_with_str(STORE)
        .and_then(|tx| tx.object_store(STORE))
        .map_err(js)?;
    // Both lists come in key order, so they pair up.
    let keys = store.get_all_keys().map_err(js)?;
    let values = store.get_all().map_err(js)?;
    finished(&keys).await?;
    finished(&values).await?;
    let keys: Array = keys.result().map_err(js)?.unchecked_into();
    let values: Array = values.result().map_err(js)?.unchecked_into();
    let mut blobs = Vec::with_capacity(keys.length() as usize);
    for (key, value) in keys.iter().zip(values.iter()) {
        let Some(key) = key.as_string().as_deref().and_then(Key::parse) else {
            continue;
        };
        let Some(bytes) = value.dyn_ref::<Uint8Array>() else {
            tracing::warn!(%key, "save blob of another type, left out");
            continue;
        };
        blobs.push((key, bytes.to_vec()));
    }
    Ok(blobs)
}

/// All the blobs in one transaction: they are stored together or not at all.
async fn write(db: &IdbDatabase, blobs: Vec<(Key, Option<Vec<u8>>)>) -> Result<()> {
    let tx = db
        .transaction_with_str_and_mode(STORE, IdbTransactionMode::Readwrite)
        .map_err(js)?;
    let store = tx.object_store(STORE).map_err(js)?;
    for (key, bytes) in blobs {
        let key = JsValue::from(key.to_string());
        match bytes {
            Some(bytes) => store.put_with_key(&Uint8Array::from(&bytes[..]), &key),
            None => store.delete(&key),
        }
        .map_err(js)?;
    }
    committed(&tx).await
}

/// Waits for a request's success or error.
async fn finished(request: &IdbRequest) -> Result<()> {
    let promise = Promise::new(&mut |resolve, reject| {
        request.set_onsuccess(Some(&resolve));
        request.set_onerror(Some(&reject));
    });
    let result = JsFuture::from(promise).await;
    request.set_onsuccess(None);
    request.set_onerror(None);
    result.map(drop).map_err(|_| match request.error() {
        Ok(Some(error)) => anyhow!("IndexedDB: {}", error.message()),
        _ => anyhow!("IndexedDB request failed"),
    })
}

/// Waits for a transaction to be committed.
async fn committed(tx: &IdbTransaction) -> Result<()> {
    let promise = Promise::new(&mut |resolve, reject| {
        tx.set_oncomplete(Some(&resolve));
        tx.set_onerror(Some(&reject));
        tx.set_onabort(Some(&reject));
    });
    let result = JsFuture::from(promise).await;
    tx.set_oncomplete(None);
    tx.set_onerror(None);
    tx.set_onabort(None);
    result.map(drop).map_err(|_| match tx.error() {
        Some(error) => anyhow!("IndexedDB: {}", error.message()),
        None => anyhow!("IndexedDB transaction failed"),
    })
}

fn js(error: JsValue) -> anyhow::Error {
    anyhow!("IndexedDB: {error:?}")
}
