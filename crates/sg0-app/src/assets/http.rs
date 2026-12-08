//! The web pack over HTTP (see `WEBPACK.md`), fetched entry by entry from the Web Worker.
//!
//! The manifest is fetched with `cache: "no-cache"` (it is the only file that changes); every
//! other file has a content-derived name and may be cached forever, by the HTTP cache and by
//! the service worker (`web/sw.js`), which keeps what was loaded available offline.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use anyhow::{Context, Result, anyhow, bail, ensure};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{RequestCache, RequestInit, Response, WorkerGlobalScope};

use super::pack::{self, MANIFEST, Manifest, PackEntry};
use super::{Archive, EntryInfo, FileId, LanguageInfo, Source};

pub struct PackSource {
    /// Ends with `/`.
    base: String,
    manifest: RefCell<Option<Rc<Manifest>>>,
    /// Active language overlay code, or `None` for base archives.
    language: RefCell<Option<String>>,
    /// Active voice language overlay code, or `None` for base `voice` archive.
    voice_language: RefCell<Option<String>>,
    /// Incremented on language switch so stale in-flight index fetches are not cached.
    lang_gen: Cell<u32>,
    /// Incremented on voice language switch so stale in-flight `voice` index fetches are not cached.
    voice_gen: Cell<u32>,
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
            language: RefCell::new(None),
            voice_language: RefCell::new(None),
            lang_gen: Cell::new(0),
            voice_gen: Cell::new(0),
            indexes: RefCell::new(HashMap::new()),
        }
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    async fn manifest(&self) -> Result<Rc<Manifest>> {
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
        let lang_gen = self.lang_gen.get();
        let voice_gen = self.voice_gen.get();
        let manifest = self.manifest().await?;
        let url = {
            let lang = self.language.borrow();
            let voice = self.voice_language.borrow();
            let path = manifest.lookup_index(lang.as_deref(), voice.as_deref(), archive)?;
            format!("{}{path}", self.base)
        };
        let text = fetch_text(&url, RequestCache::Default).await?;
        let index = Rc::new(pack::parse_index(&text).with_context(|| url.clone())?);
        if self.lang_gen.get() == lang_gen
            && (archive != Archive::VOICE || self.voice_gen.get() == voice_gen)
        {
            self.indexes.borrow_mut().insert(archive, Rc::clone(&index));
        }
        Ok(index)
    }
}

impl Source for PackSource {
    async fn languages(&self) -> Result<Vec<LanguageInfo>> {
        let manifest = self.manifest().await?;
        Ok(manifest.language_infos())
    }

    fn set_language(&self, code: Option<&str>) {
        // Owned: persists across asynchronous fetch calls.
        *self.language.borrow_mut() = code.map(str::to_owned);
        self.lang_gen.set(self.lang_gen.get().wrapping_add(1));
        self.indexes.borrow_mut().clear();
    }

    async fn voice_languages(&self) -> Result<Vec<LanguageInfo>> {
        let manifest = self.manifest().await?;
        Ok(manifest.voice_language_infos())
    }

    fn set_voice_language(&self, code: Option<&str>) {
        // Owned: persists across asynchronous fetch calls.
        *self.voice_language.borrow_mut() = code.map(str::to_owned);
        self.voice_gen.set(self.voice_gen.get().wrapping_add(1));
        self.indexes.borrow_mut().remove(&Archive::VOICE);
    }

    async fn index(&self, archive: Archive) -> Result<Vec<EntryInfo>> {
        let index = self.index_of(archive).await?;
        Ok(pack::entry_infos(&index))
    }

    async fn read(&self, archive: Archive, id: FileId, buf: Vec<u8>) -> Result<Vec<u8>> {
        let index = self.index_of(archive).await?;
        let entry = pack::lookup_entry(&index, archive, id)?;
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
