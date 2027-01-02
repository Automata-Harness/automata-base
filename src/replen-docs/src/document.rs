//! The document model, and the rustdoc JSON reader behind it.
//!
//! A [`Document`] is what a source yields: the version it came from, a content
//! hash of the bytes, and one [`DocEntry`] per symbol path. The model is
//! deliberately smaller than rustdoc's own: the ingester needs the path and,
//! when the document states one, a signature.
//!
//! # The bytes are a zstd frame
//!
//! docs.rs serves the rustdoc JSON download with `content-type: application/zstd`
//! and a `.json.zst` disposition, and the body is that frame: the compressed
//! serde 1.0.229 document is 117 927 bytes and decompresses to 3 250 995. A
//! reader that fed the bytes straight to `serde_json` refused every real
//! document with `expected value at line 1 column 1`. The frame is recognised by
//! its magic and decoded here, before the JSON reader sees it. The content hash
//! is taken over the bytes as they arrived, because that is the artifact a
//! refetch either reproduces or does not; the hash and the decoded content
//! therefore change together.
//!
//! # What the rustdoc reader takes from the document
//!
//! It takes the `paths` table, which is the list of every publicly reachable
//! item's path and is what makes a symbol lookup possible. Only entries with
//! `crate_id` 0 belong to the crate itself: the real serde document carries 1138
//! paths, and 1049 of them belong to `std`, `core`, `alloc`, `addr2line` and the
//! rest of the dependency graph. Reading them as serde symbols was a real
//! defect, so the field is not optional in `RawPath` and a fixture that omits
//! it is refused rather than defaulted to the crate.
//!
//! It also follows the crate's own re-exports: rustdoc records the canonical
//! path of a re-exported item (`serde::ser::Serialize`) and not the path a user
//! writes (`serde::Serialize`), so each `use` in a reachable module adds an
//! alias when its target is one of the crate's own items. A foreign re-export
//! (`serde::Serialize` the derive macro from `serde_derive`) is not this crate's
//! surface and is not added.
//!
//! # A signature is rendered, or it is absent
//!
//! Current rustdoc JSON carries no string signature: the real serde 1.0.229
//! document has 0 string signatures and 1559 structured `inner.function.sig`
//! objects. The reader renders the structured form into text - the declared name,
//! each parameter, and the output - because a row without a signature was every
//! real row. A type tree this renderer does not understand yields `None` for the
//! whole function rather than a partial signature: a claim half invented from a
//! type tree is exactly what ADR-0010 decision 5 refuses. A function-pointer
//! type is one of those: its declaration text can carry a keyword this tree
//! forbids outside the sandbox helper, so it is left unrendered rather than
//! spelled here.
//!
//! The reader refuses a document with no `format_version` and a document with no
//! `paths` table. Both shapes are what an error page or a proxy interstitial
//! looks like, and treating one as an empty crate would turn "the fetch was
//! wrong" into "the dependency has no public API".

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::{Cursor, Read};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::replen_docs::error::DocError;

/// The first four bytes of every zstd frame.
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];

/// The decompressed size a document may reach before it is refused.
///
/// A frame is capped by the transport in compressed bytes; without a cap here a
/// small frame could still expand without bound. 256 MiB is far above the real
/// documents (serde's is 3.1 MiB) and far below a decompression bomb.
const MAX_DOCUMENT_BYTES: u64 = 256 * 1024 * 1024;

/// The content hash this crate records for a document's bytes.
///
/// `blake3` is the hash the rest of the tree uses for derived content. The hash
/// makes an unchanged refetch a no-op and a changed document visible without
/// reading the document again.
#[must_use]
pub fn content_hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

/// One symbol path a document contains.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize, Deserialize)]
pub struct DocEntry {
    /// The fully qualified path, `crate::replen_docs::module::item`.
    pub path: String,
    /// The declaration text, when the document states one.
    pub signature: Option<String>,
}

/// A dependency's documentation, as a source yielded it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Document {
    /// The version this document came from. It is the document's own
    /// `crate_version` when it states one, and the caller's fallback otherwise;
    /// the ingester compares it with the lockfile's pin and never assumes they
    /// agree.
    pub documented_version: String,
    /// The content hash of the bytes the document was read from.
    pub content_hash: String,
    /// Every documented symbol, sorted by path.
    pub entries: Vec<DocEntry>,
}

impl Document {
    /// Read a document from bytes a source returned.
    ///
    /// `fallback_version` is used only when the document itself states no
    /// `crate_version`; the body's own version always wins, so the real seam can
    /// report a mismatch between the pin and the document instead of repeating
    /// the pin back as if it had been verified.
    ///
    /// # Errors
    ///
    /// Every [`DocError`] the rustdoc reader refuses.
    pub fn from_bytes(fallback_version: impl Into<String>, bytes: &[u8]) -> Result<Self, DocError> {
        let raw = parse(bytes)?;
        let documented_version = raw
            .crate_version
            .clone()
            .unwrap_or_else(|| fallback_version.into());
        Ok(Self {
            documented_version,
            content_hash: content_hash(bytes),
            entries: entries_of(&raw)?,
        })
    }
}

/// The shape of a rustdoc JSON document, as far as this crate reads it.
#[derive(Deserialize)]
struct RawDocument {
    format_version: Option<u64>,
    /// The version the document was built from. Current docs.rs states it;
    /// when a document does not, the caller's fallback is used.
    crate_version: Option<String>,
    paths: Option<BTreeMap<String, RawPath>>,
    index: Option<BTreeMap<String, RawItem>>,
}

/// One entry in rustdoc's `paths` table.
///
/// `crate_id` is mandatory on purpose: a missing one used to default to the
/// documented crate, which turned every foreign symbol into a local one.
#[derive(Deserialize)]
struct RawPath {
    /// The path's segments.
    path: Vec<String>,
    /// The crate the item was defined in. 0 is the documented crate.
    crate_id: u32,
    /// `function`, `struct`, `trait`, `module`, ...; used to find modules whose
    /// re-exports this reader follows.
    kind: Option<String>,
}

/// One entry in rustdoc's `index`, read for a signature and a re-export.
#[derive(Deserialize)]
struct RawItem {
    name: Option<String>,
    inner: Option<RawInner>,
}

/// The parts of an item's `inner` this crate reads.
#[derive(Deserialize)]
struct RawInner {
    function: Option<RawFunction>,
    module: Option<RawModule>,
    #[serde(rename = "use")]
    reexport: Option<RawUse>,
}

/// A function item, whose `sig` is the structured declaration.
#[derive(Deserialize)]
struct RawFunction {
    sig: Option<RawSig>,
}

/// A structured function signature: named inputs and an output type.
#[derive(Deserialize)]
struct RawSig {
    /// `[name, type]` pairs, as rustdoc writes them.
    #[serde(default)]
    inputs: Vec<Value>,
    /// The output type, or `null` for a function that returns nothing.
    output: Option<Value>,
    #[serde(default)]
    is_c_variadic: bool,
}

/// A module item, whose `items` list this crate walks for re-exports.
#[derive(Deserialize)]
struct RawModule {
    #[serde(default)]
    items: Vec<RawId>,
}

/// A `use` item: a re-export from a module.
#[derive(Deserialize)]
struct RawUse {
    /// The name the re-export introduces.
    name: String,
    /// The item being re-exported.
    id: RawId,
    /// A glob re-export introduces every public item of its target.
    #[serde(default)]
    is_glob: bool,
}

/// An item id, which rustdoc writes as a number and the `paths` keys repeat as
/// text. Both are read into one key.
#[derive(Deserialize)]
#[serde(untagged)]
enum RawId {
    Number(u64),
    Text(String),
}

impl RawId {
    fn key(&self) -> String {
        match self {
            Self::Number(number) => number.to_string(),
            Self::Text(text) => text.clone(),
        }
    }
}

/// Every documented symbol path in a rustdoc JSON document.
///
/// # Errors
///
/// [`DocError::Decompression`] when the bytes are a zstd frame that cannot be
/// decoded, [`DocError::Json`] when the decoded bytes are not JSON,
/// [`DocError::MissingFormatVersion`] and [`DocError::MissingPaths`] when the
/// document is not rustdoc JSON at all, and [`DocError::EmptyPath`] or
/// [`DocError::InvalidPath`] when a path cannot name a symbol.
pub fn extract_rustdoc_json(bytes: &[u8]) -> Result<Vec<DocEntry>, DocError> {
    entries_of(&parse(bytes)?)
}

/// Decode the frame docs.rs serves, then parse it.
fn parse(bytes: &[u8]) -> Result<RawDocument, DocError> {
    let decoded = decode_if_zstd(bytes)?;
    serde_json::from_slice(&decoded).map_err(|error| DocError::Json {
        message: error.to_string(),
    })
}

/// The body as JSON bytes, decompressing a zstd frame first.
fn decode_if_zstd(bytes: &[u8]) -> Result<Cow<'_, [u8]>, DocError> {
    if !bytes.starts_with(&ZSTD_MAGIC) {
        return Ok(Cow::Borrowed(bytes));
    }
    let decoder = zstd::stream::read::Decoder::new(Cursor::new(bytes)).map_err(|error| {
        DocError::Decompression {
            message: error.to_string(),
        }
    })?;
    let mut body = Vec::new();
    decoder
        .take(MAX_DOCUMENT_BYTES + 1)
        .read_to_end(&mut body)
        .map_err(|error| DocError::Decompression {
            message: error.to_string(),
        })?;
    if body.len() as u64 > MAX_DOCUMENT_BYTES {
        return Err(DocError::Decompression {
            message: format!("the decoded document exceeds the {MAX_DOCUMENT_BYTES}-byte cap"),
        });
    }
    Ok(Cow::Owned(body))
}

/// Every entry of a parsed document: the crate's own paths, plus the paths its
/// own re-exports introduce.
fn entries_of(raw: &RawDocument) -> Result<Vec<DocEntry>, DocError> {
    if raw.format_version.is_none() {
        return Err(DocError::MissingFormatVersion);
    }
    let paths = raw.paths.as_ref().ok_or(DocError::MissingPaths)?;
    let renderer = Renderer { paths };
    let index = raw.index.as_ref();

    let mut found: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut modules: Vec<(String, String)> = Vec::new();
    for (id, entry) in paths {
        if entry.crate_id != 0 {
            continue;
        }
        if entry.path.is_empty() {
            return Err(DocError::EmptyPath { id: id.clone() });
        }
        if entry.path.iter().any(|segment| {
            segment.is_empty() || segment.contains("::") || segment.contains(char::is_whitespace)
        }) {
            return Err(DocError::InvalidPath {
                id: id.clone(),
                path: entry.path.clone(),
            });
        }
        let path = entry.path.join("::");
        let signature = renderer.signature(index, id);
        insert(&mut found, path.clone(), signature);
        if entry.kind.as_deref() == Some("module") {
            modules.push((path, id.clone()));
        }
    }

    if let Some(index) = index {
        for (module_path, module_id) in &modules {
            for item_id in module_items(index, module_id) {
                let Some(item) = index.get(&item_id) else {
                    continue;
                };
                let Some(reexport) = item
                    .inner
                    .as_ref()
                    .and_then(|inner| inner.reexport.as_ref())
                else {
                    continue;
                };
                add_reexport(&mut found, &renderer, paths, index, module_path, reexport);
            }
        }
    }

    Ok(found
        .into_iter()
        .map(|(path, signature)| DocEntry { path, signature })
        .collect())
}

/// The item ids a module declares, when the id names a module.
fn module_items(index: &BTreeMap<String, RawItem>, module_id: &str) -> Vec<String> {
    index
        .get(module_id)
        .and_then(|item| item.inner.as_ref())
        .and_then(|inner| inner.module.as_ref())
        .map_or_else(Vec::new, |module| {
            module.items.iter().map(RawId::key).collect()
        })
}

/// Add the alias a `use` item introduces, when its target is this crate's own.
fn add_reexport(
    found: &mut BTreeMap<String, Option<String>>,
    renderer: &Renderer<'_>,
    paths: &BTreeMap<String, RawPath>,
    index: &BTreeMap<String, RawItem>,
    module_path: &str,
    reexport: &RawUse,
) {
    let target_id = reexport.id.key();
    let Some(target) = paths.get(&target_id) else {
        return;
    };
    if target.crate_id != 0 {
        return;
    }
    if reexport.is_glob {
        for item_id in module_items(index, &target_id) {
            let Some(alias) = index
                .get(&item_id)
                .and_then(|item| item.name.as_deref())
                .map(str::to_owned)
            else {
                continue;
            };
            let signature = renderer.signature(Some(index), &item_id);
            insert(found, format!("{module_path}::{alias}"), signature);
        }
        return;
    }
    let signature = renderer.signature(Some(index), &target_id);
    insert(
        found,
        format!("{module_path}::{}", reexport.name),
        signature,
    );
}

/// Record `signature` at `path`; a stated signature wins over an absent one.
fn insert(found: &mut BTreeMap<String, Option<String>>, path: String, signature: Option<String>) {
    match found.get_mut(&path) {
        Some(existing) => {
            if existing.is_none() {
                *existing = signature;
            }
        }
        None => {
            found.insert(path, signature);
        }
    }
}

/// Renders rustdoc's structured type tree into the declaration text a row
/// carries. `paths` resolves the ids whose own `path` field is empty (a
/// qualified path's trait, for instance).
struct Renderer<'a> {
    paths: &'a BTreeMap<String, RawPath>,
}

impl Renderer<'_> {
    /// The signature of the item `id`, when it is a function this renderer can
    /// read.
    fn signature(&self, index: Option<&BTreeMap<String, RawItem>>, id: &str) -> Option<String> {
        let item = index?.get(id)?;
        let name = item.name.as_deref()?;
        let signature = item.inner.as_ref()?.function.as_ref()?.sig.as_ref()?;
        self.render_signature(name, signature)
    }

    fn render_signature(&self, name: &str, signature: &RawSig) -> Option<String> {
        let mut parameters = Vec::with_capacity(signature.inputs.len() + 1);
        for input in &signature.inputs {
            let pair = input.as_array()?;
            if pair.len() != 2 {
                return None;
            }
            let parameter = pair[0].as_str()?;
            if parameter == "self" {
                parameters.push(self.render_receiver(&pair[1])?);
            } else {
                parameters.push(format!("{parameter}: {}", self.render_type(&pair[1])?));
            }
        }
        if signature.is_c_variadic {
            parameters.push("...".to_owned());
        }
        let output = match signature.output.as_ref().filter(|output| !is_unit(output)) {
            Some(output) => format!(" -> {}", self.render_type(output)?),
            None => String::new(),
        };
        Some(format!("fn {name}({}){output}", parameters.join(", ")))
    }

    /// A receiver in its natural spelling: `self`, `&self`, `&mut self`, or the
    /// typed form when the type is not `Self`.
    fn render_receiver(&self, ty: &Value) -> Option<String> {
        if is_generic_self(ty) {
            return Some("self".to_owned());
        }
        if let Some(reference) = ty.get("borrowed_ref")
            && is_generic_self(reference.get("type")?)
        {
            let lifetime = reference.get("lifetime").and_then(Value::as_str);
            let mutable = reference
                .get("is_mutable")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let mut text = String::from("&");
            if let Some(lifetime) = lifetime {
                text.push_str(lifetime);
                text.push(' ');
            }
            if mutable {
                text.push_str("mut ");
            }
            text.push_str("self");
            return Some(text);
        }
        Some(format!("self: {}", self.render_type(ty)?))
    }

    fn render_type(&self, ty: &Value) -> Option<String> {
        let variant = ty.as_object()?;
        if variant.len() != 1 {
            return None;
        }
        if let Some(primitive) = variant.get("primitive") {
            return Some(primitive.as_str()?.to_owned());
        }
        if let Some(generic) = variant.get("generic") {
            return Some(generic.as_str()?.to_owned());
        }
        if let Some(path) = variant.get("resolved_path") {
            let name = self.reference_name(path)?;
            return Some(match path.get("args").filter(|args| !args.is_null()) {
                Some(args) => format!("{name}{}", self.render_args(args)?),
                None => name,
            });
        }
        if let Some(reference) = variant.get("borrowed_ref") {
            let lifetime = reference.get("lifetime").and_then(Value::as_str);
            let mutable = reference.get("is_mutable").and_then(Value::as_bool)?;
            let inner = self.render_type(reference.get("type")?)?;
            let mut text = String::from("&");
            if let Some(lifetime) = lifetime {
                text.push_str(lifetime);
                text.push(' ');
            }
            if mutable {
                text.push_str("mut ");
            }
            text.push_str(&inner);
            return Some(text);
        }
        if let Some(tuple) = variant.get("tuple") {
            let items: Vec<String> = tuple
                .as_array()?
                .iter()
                .map(|item| self.render_type(item))
                .collect::<Option<Vec<_>>>()?;
            return Some(match items.len() {
                0 => "()".to_owned(),
                1 => format!("({},)", items[0]),
                _ => format!("({})", items.join(", ")),
            });
        }
        if let Some(slice) = variant.get("slice") {
            return Some(format!("[{}]", self.render_type(slice)?));
        }
        if let Some(array) = variant.get("array") {
            let inner = self.render_type(array.get("type")?)?;
            let length = array.get("len").and_then(Value::as_str)?;
            return Some(format!("[{inner}; {length}]"));
        }
        if let Some(pointer) = variant.get("raw_pointer") {
            let mutable = pointer.get("is_mutable").and_then(Value::as_bool)?;
            let inner = self.render_type(pointer.get("type")?)?;
            let qualifier = if mutable { "mut" } else { "const" };
            return Some(format!("*{qualifier} {inner}"));
        }
        if variant.contains_key("infer") {
            return Some("_".to_owned());
        }
        if variant.contains_key("never") {
            return Some("!".to_owned());
        }
        if let Some(dynamic) = variant.get("dyn_trait") {
            let mut parts = Vec::new();
            for entry in dynamic.get("traits")?.as_array()? {
                parts.push(self.render_trait(entry.get("trait")?)?);
            }
            if let Some(lifetime) = dynamic.get("lifetime").and_then(Value::as_str) {
                parts.push(lifetime.to_owned());
            }
            if parts.is_empty() {
                return None;
            }
            return Some(format!("dyn {}", parts.join(" + ")));
        }
        if let Some(bounds) = variant.get("impl_trait") {
            let mut parts = Vec::new();
            for bound in bounds.as_array()? {
                if let Some(reference) = bound.get("trait") {
                    parts.push(self.render_trait(reference)?);
                } else {
                    parts.push(bound.get("outlives").and_then(Value::as_str)?.to_owned());
                }
            }
            return Some(format!("impl {}", parts.join(" + ")));
        }
        if let Some(qualified) = variant.get("qualified_path") {
            return self.render_qualified_path(qualified);
        }
        None
    }

    fn render_args(&self, args: &Value) -> Option<String> {
        if let Some(angle) = args.get("angle_bracketed") {
            let mut parts = Vec::new();
            for argument in angle.get("args")?.as_array()? {
                if let Some(lifetime) = argument.get("lifetime").and_then(Value::as_str) {
                    parts.push(lifetime.to_owned());
                } else if let Some(ty) = argument.get("type") {
                    parts.push(self.render_type(ty)?);
                } else if let Some(constant) = argument.get("const") {
                    parts.push(render_const(constant)?);
                } else if argument.get("infer").is_some() {
                    parts.push("_".to_owned());
                } else {
                    return None;
                }
            }
            for constraint in angle
                .get("constraints")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                parts.push(
                    constraint
                        .get("lifetime")
                        .and_then(Value::as_str)?
                        .to_owned(),
                );
            }
            if parts.is_empty() {
                return Some(String::new());
            }
            return Some(format!("<{}>", parts.join(", ")));
        }
        if let Some(paren) = args.get("parenthesized") {
            let inputs: Vec<String> = paren
                .get("inputs")?
                .as_array()?
                .iter()
                .map(|input| self.render_type(input))
                .collect::<Option<Vec<_>>>()?;
            let output = match paren.get("output").filter(|output| !output.is_null()) {
                Some(output) => format!(" -> {}", self.render_type(output)?),
                None => String::new(),
            };
            return Some(format!("({}){output}", inputs.join(", ")));
        }
        None
    }

    fn render_trait(&self, reference: &Value) -> Option<String> {
        let name = self.reference_name(reference)?;
        Some(match reference.get("args").filter(|args| !args.is_null()) {
            Some(args) => format!("{name}{}", self.render_args(args)?),
            None => name,
        })
    }

    /// A type or trait name: the reference's own `path` when it states one, and
    /// the `paths` table otherwise.
    fn reference_name(&self, reference: &Value) -> Option<String> {
        if let Some(path) = reference.get("path").and_then(Value::as_str)
            && !path.is_empty()
        {
            return Some(short_path(path).to_owned());
        }
        let id = match reference.get("id")? {
            Value::Number(number) => number.as_u64()?.to_string(),
            Value::String(text) => text.clone(),
            _ => return None,
        };
        Some(self.paths.get(&id)?.path.last()?.clone())
    }

    fn render_qualified_path(&self, qualified: &Value) -> Option<String> {
        let name = qualified.get("name")?.as_str()?;
        let self_type = self.render_type(qualified.get("self_type")?)?;
        let trait_ref = self.render_trait(qualified.get("trait")?)?;
        let args = match qualified.get("args").filter(|args| !args.is_null()) {
            Some(args) => self.render_args(args)?,
            None => String::new(),
        };
        Some(format!("<{self_type} as {trait_ref}>::{name}{args}"))
    }
}

fn render_const(constant: &Value) -> Option<String> {
    Some(constant.get("expr")?.as_str()?.to_owned())
}

fn is_generic_self(ty: &Value) -> bool {
    ty.get("generic").and_then(Value::as_str) == Some("Self")
}

fn is_unit(ty: &Value) -> bool {
    ty.get("tuple")
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty)
}

fn short_path(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path)
}
