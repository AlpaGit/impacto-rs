//! The web pack over HTTP (see `WEBPACK.md`), fetched entry by entry from the Web Worker.
//!
//! The manifest is fetched with `cache: "no-cache"` (it is the only file that changes); every
//! other file has a content-derived name and may be cached forever, by the HTTP cache and by
//! the service worker (`web/sw.js`), which keeps what was loaded available offline.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use anyhow::{Context, Result, anyhow, bail, ensure};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{RequestCache, RequestInit, Response, WorkerGlobalScope};

use super::pack::{self, ArchiveIndex, Format, MANIFEST, PackEntry};
use super::{Archive, EntryInfo, FileId, Source};

pub struct PackSource {
    /// Ends with `/`.
    base: String,
    manifest: RefCell<Option<Rc<Vec<ArchiveIndex>>>>,
    // Rc: a read holds its archive's index across awaits without holding the RefCell.
    indexes: RefCell<HashMap<Archive, Rc<Vec<PackEntry>>>>,
}

impl PackSource {
    pub fn new(mut base: String) -> Self {
        if !base.ends_with('/') {
            base.push('/');
        }
        Self {
            base,
            manifest: RefCell::new(None),
            indexes: RefCell::new(HashMap::new()),
        }
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    async fn manifest(&self) -> Result<Rc<Vec<ArchiveIndex>>> {
        if let Some(manifest) = &*self.manifest.borrow() {
            return Ok(Rc::clone(manifest));
        }
        let url = format!("{}{MANIFEST}", self.base);
        let text = fetch_text(&url, RequestCache::NoCache).await?;
        let manifest = Rc::new(pack::parse_manifest(&text).with_context(|| url.clone())?);
        *self.manifest.borrow_mut() = Some(Rc::clone(&manifest));
        Ok(manifest)
    }

    async fn index_of(&self, archive: Archive) -> Result<Rc<Vec<PackEntry>>> {
        if let Some(index) = self.indexes.borrow().get(&archive) {
            return Ok(Rc::clone(index));
        }
        let manifest = self.manifest().await?;
        let path = &manifest
            .iter()
            .find(|a| a.archive == archive.0)
            .with_context(|| format!("the pack has no {} archive", archive.0))?
            .index;
        let url = format!("{}{path}", self.base);
        let text = fetch_text(&url, RequestCache::Default).await?;
        let index = Rc::new(pack::parse_index(&text).with_context(|| url.clone())?);
        self.indexes.borrow_mut().insert(archive, Rc::clone(&index));
        Ok(index)
    }
}

impl Source for PackSource {
    async fn index(&self, archive: Archive) -> Result<Vec<EntryInfo>> {
        let index = self.index_of(archive).await?;
        Ok(index
            .iter()
            .map(|e| EntryInfo {
                id: e.id,
                name: e.name.clone(),
                size: e.size,
            })
            .collect())
    }

    async fn read(&self, archive: Archive, id: FileId, buf: Vec<u8>) -> Result<Vec<u8>> {
        let index = self.index_of(archive).await?;
        // Indexes are sorted by id (checked when parsed).
        let entry = index
            .binary_search_by_key(&id, |e| e.id)
            .map(|i| &index[i])
            .map_err(|_| anyhow!("the pack has no file {} in {}", id.0, archive.0))?;
        if entry.format != Format::Orig {
            bail!(
                "{} is packed as \"{}\", which this version cannot read",
                entry.name,
                entry.format.as_str()
            );
        }
        let url = format!("{}{}/{}", self.base, archive.0, entry.file);
        let bytes = fetch(&url, RequestCache::Default, buf).await?;
        ensure!(
            bytes.len() as u64 == entry.size,
            "{url}: {} bytes received, {} expected",
            bytes.len(),
            entry.size
        );
        Ok(bytes)
    }
}

fn js_message(value: &JsValue) -> String {
    value
        .dyn_ref::<js_sys::Error>()
        .map(|e| String::from(e.message()))
        .unwrap_or_else(|| format!("{value:?}"))
}

async fn fetch_text(url: &str, cache: RequestCache) -> Result<String> {
    let bytes = fetch(url, cache, Vec::new()).await?;
    String::from_utf8(bytes).map_err(|_| anyhow!("{url} is not UTF-8 text"))
}

/// GETs `url` into `buf` (cleared first, capacity reused). Errors name the URL and say
/// whether the network or the server failed.
async fn fetch(url: &str, cache: RequestCache, mut buf: Vec<u8>) -> Result<Vec<u8>> {
    let scope: WorkerGlobalScope = js_sys::global().unchecked_into();
    let init = RequestInit::new();
    init.set_cache(cache);
    let response: Response = JsFuture::from(scope.fetch_with_str_and_init(url, &init))
        .await
        .map_err(|e| anyhow!("serveur injoignable ({url}) : {}", js_message(&e)))?
        .unchecked_into();
    if !response.ok() {
        bail!(
            "{url} : HTTP {} {}",
            response.status(),
            response.status_text()
        );
    }
    let body = response
        .array_buffer()
        .map_err(|e| anyhow!("{url} : {}", js_message(&e)))?;
    let data = JsFuture::from(body)
        .await
        .map_err(|e| anyhow!("transfert interrompu ({url}) : {}", js_message(&e)))?;
    let array = js_sys::Uint8Array::new(&data);
    buf.clear();
    buf.resize(array.length() as usize, 0);
    array.copy_to(&mut buf);
    Ok(buf)
}
