//! The font registry on Windows. DirectWrite answers the layout's resolver
//! queries the way Chrome on Windows matches fonts: Skia's DirectWrite font
//! manager (`FindFamilyName`, then `GetFirstMatchingFont` for the weight and
//! slope, simulations as synthetic bold and oblique) behind Blink's family
//! aliases (`AlternateFamilyName`: Helvetica is Arial, Times is Times New
//! Roman, Courier is Courier New), and `IDWriteFontFallback::MapCharacters`
//! for characters the font lacks. `system-ui` is the system message font,
//! Segoe UI. The public interface is `CoreTextRegistry`'s.

use super::{
    FaceSource, FallbackManifest, FamilyInfo, MANIFEST_SAMPLES, ManifestFace, ProjectDescriptors,
    ProjectStyle, ScriptFallback, StyleInfo, content_key, select_face, source_key, web_synthesis,
};
use crate::font::{FaceFacts, FaceId, FaceInfo, FontBytes, FontDesc, FontResolver, WebDescriptors};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use windows::core::BOOL;
use windows::Win32::Graphics::DirectWrite::*;
use windows::core::{Interface, PCWSTR, implement};

/// Chrome's system-ui on Windows: the message font of the non-client
/// metrics, Segoe UI on Windows 10 and 11.
const SYSTEM_UI: &str = "Segoe UI";
/// Chrome's emoji font on Windows.
const EMOJI: &str = "Segoe UI Emoji";
/// Chrome's default standard font on Windows (`locale_settings_win.grd`).
const STANDARD: &str = "Times New Roman";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// Blink's `AlternateFamilyName` (font_cache.cc), Windows branch.
fn alternate_family(family: &str) -> Option<&'static str> {
    match family.to_ascii_lowercase().as_str() {
        "courier" => Some("Courier New"),
        "courier new" => Some("Courier"),
        "times" => Some("Times New Roman"),
        "times new roman" => Some("Times"),
        "arial" => Some("Helvetica"),
        "helvetica" => Some("Arial"),
        _ => None,
    }
}

fn is_system_ui(family: &str) -> bool {
    ["system-ui", "-apple-system", "blinkmacsystemfont"]
        .iter()
        .any(|a| family.eq_ignore_ascii_case(a))
}

/// The en-us string of `strings`, else its first.
fn localized(strings: &IDWriteLocalizedStrings) -> String {
    // SAFETY: indices come from the collection itself; buffers hold the
    // reported length plus the terminator.
    unsafe {
        let mut index = 0u32;
        let mut exists = BOOL(0);
        let en = wide("en-us");
        let _ = strings.FindLocaleName(PCWSTR(en.as_ptr()), &mut index, &mut exists);
        if !exists.as_bool() {
            index = 0;
        }
        let Ok(len) = strings.GetStringLength(index) else {
            return String::new();
        };
        let mut buf = vec![0u16; len as usize + 1];
        if strings.GetString(index, &mut buf).is_err() {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

fn informational(font: &IDWriteFont, id: DWRITE_INFORMATIONAL_STRING_ID) -> Option<String> {
    let mut strings = None;
    let mut exists = BOOL(0);
    // SAFETY: out-pointers to locals.
    unsafe { font.GetInformationalStrings(id, &mut strings, &mut exists) }.ok()?;
    let s = localized(&strings.filter(|_| exists.as_bool())?);
    (!s.is_empty()).then_some(s)
}

fn family_name_of(font: &IDWriteFont) -> String {
    // SAFETY: plain getters on a live font.
    unsafe { font.GetFontFamily().and_then(|f| f.GetFamilyNames()) }
        .map(|n| localized(&n))
        .unwrap_or_default()
}

fn postscript_name_of(font: &IDWriteFont) -> String {
    informational(font, DWRITE_INFORMATIONAL_STRING_POSTSCRIPT_NAME)
        .or_else(|| informational(font, DWRITE_INFORMATIONAL_STRING_FULL_NAME))
        .unwrap_or_default()
}

fn style_name_of(font: &IDWriteFont) -> String {
    // SAFETY: a plain getter on a live font.
    unsafe { font.GetFaceNames() }
        .map(|n| localized(&n))
        .unwrap_or_default()
}

/// The font file behind `face` (local fonts only) and the face's index in it.
fn file_of(face: &IDWriteFontFace) -> Option<(PathBuf, u32)> {
    // SAFETY: the file array is sized from the first call; the key pointer
    // and size come from the file and are only passed back to its loader.
    unsafe {
        let mut count = 0u32;
        face.GetFiles(&mut count, None).ok()?;
        if count == 0 {
            return None;
        }
        let mut files: Vec<Option<IDWriteFontFile>> = vec![None; count as usize];
        face.GetFiles(&mut count, Some(files.as_mut_ptr())).ok()?;
        let file = files.into_iter().next()??;
        let loader: IDWriteLocalFontFileLoader = file.GetLoader().ok()?.cast().ok()?;
        let mut key = std::ptr::null_mut();
        let mut size = 0u32;
        file.GetReferenceKey(&mut key, &mut size).ok()?;
        let len = loader.GetFilePathLengthFromKey(key, size).ok()?;
        let mut path = vec![0u16; len as usize + 1];
        loader.GetFilePathFromKey(key, size, &mut path).ok()?;
        Some((
            PathBuf::from(String::from_utf16_lossy(&path[..len as usize])),
            face.GetIndex(),
        ))
    }
}

/// What an installed family offers for variation (`inspectFont`): `None` when
/// no installed face has that family, else the axes of its first variable
/// face (empty for a static family).
pub fn installed_family_axes(family: &str) -> Option<Vec<crate::font::Axis>> {
    let key = family.trim().trim_matches(|c| c == '"' || c == '\'');
    if key.is_empty() {
        return None;
    }
    let name: Vec<u16> = wide(key);
    // SAFETY: factory creation, a NUL-terminated name and out-pointers to locals.
    let fonts = unsafe {
        let factory: IDWriteFactory2 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?;
        let mut collection = None;
        factory.GetSystemFontCollection(&mut collection, false).ok()?;
        let collection = collection?;
        let mut index = 0u32;
        let mut exists = BOOL(0);
        collection
            .FindFamilyName(PCWSTR(name.as_ptr()), &mut index, &mut exists)
            .ok()?;
        if !exists.as_bool() {
            return None;
        }
        DirectWriteRegistry::family_fonts(&collection.GetFontFamily(index).ok()?)
    };
    for font in fonts {
        let Some((path, index)) = unsafe { font.CreateFontFace() }.ok().and_then(|f| file_of(&f))
        else {
            continue;
        };
        let Ok(data) = std::fs::read(&path) else {
            continue;
        };
        let axes = crate::font::axes(data.as_slice(), index);
        if !axes.is_empty() {
            return Some(axes);
        }
    }
    Some(vec![])
}

/// The face's variation coordinates (named instances of variable fonts),
/// as `(tag, value)` with big-endian tags, sorted by tag.
fn coords_of(face: &IDWriteFontFace) -> Vec<(u32, f32)> {
    let Ok(face5) = face.cast::<IDWriteFontFace5>() else {
        return Vec::new();
    };
    // SAFETY: the buffer holds the reported number of axis values.
    unsafe {
        if !face5.HasVariations().as_bool() {
            return Vec::new();
        }
        let mut values = vec![DWRITE_FONT_AXIS_VALUE::default(); face5.GetFontAxisValueCount() as usize];
        if face5.GetFontAxisValues(&mut values).is_err() {
            return Vec::new();
        }
        let mut coords: Vec<(u32, f32)> = values
            .iter()
            // DirectWrite packs tags little-endian (DWRITE_MAKE_FONT_AXIS_TAG).
            .map(|v| (u32::from_be_bytes((v.axisTag.0 as u32).to_le_bytes()), v.value))
            .collect();
        coords.sort_by_key(|c| c.0);
        coords
    }
}

/// One string for `MapCharacters`, read in `locale`.
#[implement(IDWriteTextAnalysisSource)]
struct OneString {
    text: Vec<u16>,
    locale: Vec<u16>,
}

#[allow(non_snake_case)]
impl IDWriteTextAnalysisSource_Impl for OneString_Impl {
    fn GetTextAtPosition(
        &self,
        position: u32,
        text: *mut *mut u16,
        length: *mut u32,
    ) -> windows::core::Result<()> {
        let p = position as usize;
        // SAFETY: DirectWrite passes valid out-pointers; the string lives as
        // long as this source.
        unsafe {
            if p < self.text.len() {
                *text = self.text.as_ptr().add(p) as *mut u16;
                *length = (self.text.len() - p) as u32;
            } else {
                *text = std::ptr::null_mut();
                *length = 0;
            }
        }
        Ok(())
    }

    fn GetTextBeforePosition(
        &self,
        position: u32,
        text: *mut *mut u16,
        length: *mut u32,
    ) -> windows::core::Result<()> {
        let p = position as usize;
        // SAFETY: as above.
        unsafe {
            if p > 0 && p <= self.text.len() {
                *text = self.text.as_ptr() as *mut u16;
                *length = p as u32;
            } else {
                *text = std::ptr::null_mut();
                *length = 0;
            }
        }
        Ok(())
    }

    fn GetParagraphReadingDirection(&self) -> DWRITE_READING_DIRECTION {
        DWRITE_READING_DIRECTION_LEFT_TO_RIGHT
    }

    fn GetLocaleName(
        &self,
        position: u32,
        length: *mut u32,
        locale: *mut *mut u16,
    ) -> windows::core::Result<()> {
        // SAFETY: as above.
        unsafe {
            *length = (self.text.len() as u32).saturating_sub(position);
            *locale = self.locale.as_ptr() as *mut u16;
        }
        Ok(())
    }

    fn GetNumberSubstitution(
        &self,
        position: u32,
        length: *mut u32,
        substitution: windows::core::OutRef<IDWriteNumberSubstitution>,
    ) -> windows::core::Result<()> {
        // SAFETY: as above.
        unsafe { *length = (self.text.len() as u32).saturating_sub(position) };
        substitution.write(None)
    }
}

/// A typeface the registry has handed out.
struct Face {
    info: FaceInfo,
    /// The DirectWrite family the face belongs to (the base family of its
    /// fallback lookups); empty for project fonts.
    family: String,
}

/// A project font face: a `FontFace` the project registers under a family
/// name. The bytes are sanitized as Blink sanitizes web fonts.
struct ProjectFace {
    family: String,
    descriptors: ProjectDescriptors,
    data: FontBytes,
    blob: String,
    postscript_name: String,
    style_name: String,
}

/// Errors from registering fonts with the registry.
#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    #[error("the data is not a font the web font sanitizer accepts")]
    NotAFont,
    #[error("unknown face {0}")]
    UnknownFace(u32),
    #[error("unknown font blob {0}")]
    UnknownBlob(String),
    #[error("font blob {blob} has no face {index}: {source}")]
    Subset {
        blob: String,
        index: u32,
        source: read_fonts::ReadError,
    },
}

/// Byte lengths of font payloads retained by this registry (see
/// `CoreTextRegistry`'s).
#[derive(Debug, Clone, Copy, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FontMemoryUsage {
    pub files: usize,
    pub file_bytes: u64,
    pub blobs: usize,
    pub blob_bytes: u64,
    pub sources: usize,
    pub source_bytes: u64,
    pub project_faces: usize,
    pub project_face_bytes: u64,
    pub faces: usize,
    pub face_bytes: u64,
    pub subsets: usize,
    pub subset_bytes: u64,
    pub unique_full_bytes: u64,
    pub total_unique_payload_bytes: u64,
}

/// A read-only mapping of an installed font file.
struct MappedFont(memmap2::Mmap);

impl AsRef<[u8]> for MappedFont {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

pub struct DirectWriteRegistry {
    collection: IDWriteFontCollection,
    fallback: IDWriteFontFallback,
    /// BCP 47 name of the user's locale, NUL-terminated (fallback lookups).
    locale: Vec<u16>,
    faces: Vec<Face>,
    by_key: HashMap<String, FaceId>,
    family_cache: HashMap<(String, u32, bool), Option<FaceId>>,
    files: HashMap<PathBuf, (FontBytes, String)>,
    blobs: HashMap<String, FontBytes>,
    variable: HashMap<String, Option<FaceId>>,
    project: Vec<ProjectFace>,
    sources: HashMap<String, (FontBytes, String)>,
    subsets: HashMap<(String, u32), Arc<Vec<u8>>>,
    manifests: HashMap<String, FallbackManifest>,
    generation: u64,
    system_epoch: u64,
}

// DirectWrite's shared factory objects are free-threaded.
unsafe impl Send for DirectWriteRegistry {}

impl DirectWriteRegistry {
    pub fn new() -> Self {
        Self::try_new().expect("DirectWrite is unavailable")
    }

    /// `new`, or `None` when DirectWrite cannot start.
    pub fn try_new() -> Option<Self> {
        // SAFETY: factory creation and getters with out-pointers to locals.
        unsafe {
            let factory: IDWriteFactory2 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?;
            let mut collection = None;
            factory.GetSystemFontCollection(&mut collection, false).ok()?;
            let fallback = factory.GetSystemFontFallback().ok()?;
            let mut locale = vec![0u16; 85];
            let n = windows::Win32::Globalization::GetUserDefaultLocaleName(&mut locale);
            if n <= 1 {
                locale = wide("en-US");
            } else {
                locale.truncate(n as usize);
            }
            Some(DirectWriteRegistry {
                collection: collection?,
                fallback,
                locale,
                faces: Vec::new(),
                by_key: HashMap::new(),
                family_cache: HashMap::new(),
                files: HashMap::new(),
                blobs: HashMap::new(),
                variable: HashMap::new(),
                project: Vec::new(),
                sources: HashMap::new(),
                subsets: HashMap::new(),
                manifests: HashMap::new(),
                generation: 0,
                system_epoch: {
                    crate::system_fonts::watch();
                    crate::system_fonts::epoch()
                },
            })
        }
    }

    /// Installed font files read so far, with their sizes.
    pub fn files_read(&self) -> Vec<(PathBuf, u64)> {
        let mut out: Vec<(PathBuf, u64)> = self
            .files
            .iter()
            .map(|(p, (d, _))| (p.clone(), d.as_slice().len() as u64))
            .collect();
        out.sort();
        out
    }

    pub fn memory_usage(&self) -> FontMemoryUsage {
        let bytes = |data: &FontBytes| data.as_slice().len() as u64;
        let mut usage = FontMemoryUsage {
            files: self.files.len(),
            blobs: self.blobs.len(),
            sources: self.sources.len(),
            project_faces: self.project.len(),
            faces: self.faces.len(),
            subsets: self.subsets.len(),
            ..FontMemoryUsage::default()
        };
        usage.file_bytes = self.files.values().map(|(d, _)| bytes(d)).sum();
        usage.blob_bytes = self.blobs.values().map(bytes).sum();
        usage.source_bytes = self.sources.values().map(|(d, _)| bytes(d)).sum();
        usage.project_face_bytes = self.project.iter().map(|f| bytes(&f.data)).sum();
        usage.face_bytes = self.faces.iter().map(|f| bytes(&f.info.data)).sum();
        usage.subset_bytes = self.subsets.values().map(|b| b.len() as u64).sum();
        let mut seen = HashSet::new();
        usage.unique_full_bytes = self
            .files
            .values()
            .map(|(d, _)| d)
            .chain(self.blobs.values())
            .chain(self.sources.values().map(|(d, _)| d))
            .chain(self.project.iter().map(|f| &f.data))
            .chain(self.faces.iter().map(|f| &f.info.data))
            .filter(|d| seen.insert(d.id()))
            .map(bytes)
            .sum();
        usage.total_unique_payload_bytes = usage.unique_full_bytes + usage.subset_bytes;
        usage
    }

    pub fn faces(&self) -> impl Iterator<Item = (FaceId, &FaceInfo)> {
        self.faces
            .iter()
            .enumerate()
            .map(|(i, f)| (i as FaceId, &f.info))
    }

    /// Increments whenever project fonts or sources change, and with every
    /// change of the installed fonts (see `CoreTextRegistry::generation`).
    pub fn generation(&self) -> u64 {
        self.generation.wrapping_add(crate::system_fonts::epoch())
    }

    fn sync_system(&mut self) {
        let epoch = crate::system_fonts::epoch();
        if epoch == self.system_epoch {
            return;
        }
        self.system_epoch = epoch;
        self.by_key.clear();
        self.family_cache.clear();
        self.files.clear();
        self.variable.clear();
        self.manifests.clear();
    }

    // ------------------------------------------------------------ project fonts

    /// Registers a project font face under `family`; project families take
    /// precedence over installed families of the same name.
    pub fn add_project_font(
        &mut self,
        family: &str,
        data: &[u8],
        index: u32,
        descriptors: ProjectDescriptors,
    ) -> Result<(), RegistryError> {
        let (data, blob) = sanitized_web_font(data, index)?;
        let (postscript_name, style_name) = names_of(data.as_slice());
        self.sources
            .insert(family.to_string(), (data.clone(), blob.clone()));
        self.blobs.insert(blob.clone(), data.clone());
        self.project.push(ProjectFace {
            family: family.to_string(),
            descriptors,
            data,
            blob,
            postscript_name,
            style_name,
        });
        self.changed();
        Ok(())
    }

    /// Sets the variable-font source for `family` without registering a family.
    pub fn set_font_source(&mut self, family: &str, data: &[u8]) -> Result<(), RegistryError> {
        let (data, blob) = sanitized_web_font(data, 0)?;
        self.blobs.insert(blob.clone(), data.clone());
        self.sources.insert(family.to_string(), (data, blob));
        self.changed();
        Ok(())
    }

    /// DirectWrite's fallback needs no warming.
    pub fn warm_fallback(&self, _face: FaceId) {}

    /// Removes every project font and source (a project closed).
    pub fn clear_project_fonts(&mut self) {
        self.project.clear();
        self.sources.clear();
        self.changed();
    }

    fn changed(&mut self) {
        self.variable.clear();
        self.generation += 1;
    }

    fn project_face(&mut self, family: &str, desc: &FontDesc) -> Option<FaceId> {
        let candidates: Vec<usize> = (0..self.project.len())
            .filter(|&i| self.project[i].family.eq_ignore_ascii_case(family))
            .collect();
        if candidates.is_empty() {
            return None;
        }
        let descriptors: Vec<ProjectDescriptors> = candidates
            .iter()
            .rev()
            .map(|&i| self.project[i].descriptors)
            .collect();
        let chosen = candidates[candidates.len() - 1 - select_face(&descriptors, desc)?];
        let (bold, italic) = web_synthesis(&self.project[chosen].descriptors, desc);
        let p = &self.project[chosen];
        let face = FaceInfo {
            data: p.data.clone(),
            index: 0,
            blob: p.blob.clone(),
            coords: Vec::new(),
            synthetic_bold: bold,
            synthetic_italic: italic,
            custom: true,
            web: Some(p.descriptors.web()),
            synthesized_hyphens: [None, None],
            postscript_name: p.postscript_name.clone(),
            typeface_key: format!("custom:{}:0:{:?}", p.blob, Some(p.descriptors.web())),
            fallback_key: (!p.postscript_name.is_empty()).then(|| p.postscript_name.clone()),
            facts: FaceFacts::of(p.data.as_slice(), 0),
        };
        Some(self.intern_info(face, String::new()))
    }

    // ------------------------------------------------------------ enumeration

    fn installed_families(&self) -> Vec<IDWriteFontFamily> {
        // SAFETY: indices below the collection's count.
        unsafe {
            (0..self.collection.GetFontFamilyCount())
                .filter_map(|i| self.collection.GetFontFamily(i).ok())
                .collect()
        }
    }

    fn find_family(&self, family: &str) -> Option<IDWriteFontFamily> {
        let name = wide(family);
        let mut index = 0u32;
        let mut exists = BOOL(0);
        // SAFETY: a NUL-terminated name and out-pointers to locals.
        unsafe {
            self.collection
                .FindFamilyName(PCWSTR(name.as_ptr()), &mut index, &mut exists)
                .ok()?;
            if !exists.as_bool() {
                return None;
            }
            self.collection.GetFontFamily(index).ok()
        }
    }

    fn family_fonts(family: &IDWriteFontFamily) -> Vec<IDWriteFont> {
        // SAFETY: indices below the family's count.
        unsafe {
            (0..family.GetFontCount())
                .filter_map(|i| family.GetFont(i).ok())
                .filter(|f| f.GetSimulations() == DWRITE_FONT_SIMULATIONS_NONE)
                .collect()
        }
    }

    /// Installed families followed by project families not already listed.
    pub fn family_names(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .installed_families()
            .iter()
            // SAFETY: a plain getter on a live family.
            .filter_map(|f| unsafe { f.GetFamilyNames() }.ok().map(|n| localized(&n)))
            .filter(|n| !n.is_empty())
            .collect();
        out.sort_by_key(|n| n.to_lowercase());
        out.dedup();
        let mut seen: HashSet<String> = out.iter().map(|s| s.to_lowercase()).collect();
        for p in &self.project {
            if seen.insert(p.family.to_lowercase()) {
                out.push(p.family.clone());
            }
        }
        out
    }

    /// One family's faces and whether any of them is variable.
    pub fn family_info(&mut self, family: &str) -> Option<FamilyInfo> {
        self.sync_system();
        let project: Vec<StyleInfo> = self
            .project
            .iter()
            .filter(|p| p.family.eq_ignore_ascii_case(family))
            .map(|p| StyleInfo {
                name: p.style_name.clone(),
                postscript_name: p.postscript_name.clone(),
                weight: p.descriptors.weight.0,
                italic: p.descriptors.style != ProjectStyle::Normal,
            })
            .collect();
        if !project.is_empty() {
            let variable = self
                .project
                .iter()
                .filter(|p| p.family.eq_ignore_ascii_case(family))
                .any(|p| !crate::font::axes(p.data.as_slice(), 0).is_empty());
            return Some(FamilyInfo {
                name: family.to_string(),
                styles: project,
                variable,
                project: true,
            });
        }
        let found = self.find_family(family)?;
        let mut variable = false;
        let mut styles: Vec<StyleInfo> = Self::family_fonts(&found)
            .iter()
            .map(|font| {
                // SAFETY: plain getters on a live font.
                let (weight, style) = unsafe { (font.GetWeight().0, font.GetStyle()) };
                if !variable {
                    variable = unsafe { font.CreateFontFace() }
                        .ok()
                        .and_then(|f| f.cast::<IDWriteFontFace5>().ok())
                        .is_some_and(|f| unsafe { f.HasVariations() }.as_bool());
                }
                StyleInfo {
                    name: style_name_of(font),
                    postscript_name: postscript_name_of(font),
                    weight: weight as f32,
                    italic: style != DWRITE_FONT_STYLE_NORMAL,
                }
            })
            .collect();
        styles.sort_by(|a, b| a.weight.total_cmp(&b.weight).then(a.italic.cmp(&b.italic)));
        Some(FamilyInfo {
            name: family.to_string(),
            styles,
            variable,
            project: false,
        })
    }

    /// The faces of `family` as font sources, for level 2 layout.
    pub fn family_faces(&mut self, family: &str) -> Vec<FaceSource> {
        self.sync_system();
        let project: Vec<FaceSource> = self
            .project
            .iter()
            .filter(|p| p.family.eq_ignore_ascii_case(family))
            .map(|p| FaceSource {
                blob: p.blob.clone(),
                index: 0,
                postscript_name: p.postscript_name.clone(),
            })
            .collect();
        if !project.is_empty() {
            return project;
        }
        let name = if is_system_ui(family) { SYSTEM_UI } else { family };
        let fonts = self
            .find_family(name)
            .or_else(|| alternate_family(name).and_then(|a| self.find_family(a)))
            .map(|f| Self::family_fonts(&f))
            .unwrap_or_default();
        let mut out: Vec<FaceSource> = Vec::new();
        for font in fonts {
            let Some((data, index, blob)) = self.font_bytes(&font) else {
                continue;
            };
            drop(data);
            let source = FaceSource {
                blob,
                index,
                postscript_name: postscript_name_of(&font),
            };
            if !out.iter().any(|f| f.blob == source.blob && f.index == source.index) {
                out.push(source);
            }
        }
        out
    }

    /// The fallback order level 2 layout gives Parley, built from
    /// DirectWrite's substitutes for `MANIFEST_SAMPLES` with `base_family` as
    /// the font being substituted. Cached per base family.
    pub fn fallback_manifest(&mut self, base_family: &str) -> FallbackManifest {
        self.sync_system();
        if let Some(m) = self.manifests.get(base_family) {
            return m.clone();
        }
        let manifest = self.build_fallback_manifest(base_family);
        self.manifests
            .insert(base_family.to_string(), manifest.clone());
        manifest
    }

    fn build_fallback_manifest(&mut self, base_family: &str) -> FallbackManifest {
        let mut manifest = FallbackManifest {
            base_family: base_family.to_string(),
            ..Default::default()
        };
        let name = if is_system_ui(base_family) {
            SYSTEM_UI.to_string()
        } else {
            base_family.to_string()
        };
        let mut bases = Vec::new();
        for weight in [400.0, 700.0] {
            let desc = FontDesc {
                weight,
                italic: false,
                size: 16.0,
            };
            bases.extend(self.match_font(&name, &desc));
        }
        let Some(first) = bases.first().cloned() else {
            return manifest;
        };
        let base_name = family_name_of(&first);
        let mut faces: Vec<ManifestFace> = Vec::new();
        let add_face = |reg: &mut Self, faces: &mut Vec<ManifestFace>, family: &str, font: &IDWriteFont| {
            let Some((_, index, blob)) = reg.font_bytes(font) else {
                return;
            };
            let face = ManifestFace {
                family: family.to_string(),
                source: FaceSource {
                    blob,
                    index,
                    postscript_name: postscript_name_of(font),
                },
            };
            if !faces.contains(&face) {
                faces.push(face);
            }
        };
        for base in &bases {
            add_face(self, &mut faces, base_family, base);
        }
        for (script, language, sample) in MANIFEST_SAMPLES {
            let mut entry: Option<ScriptFallback> = None;
            for base in &bases {
                let Some(font) = self.map_characters(sample, language, &base_name, base) else {
                    continue;
                };
                let mut family = family_name_of(&font);
                if family.is_empty() {
                    continue;
                }
                if family == base_name {
                    family = base_family.to_string();
                } else {
                    add_face(self, &mut faces, &family, &font);
                }
                let e = entry.get_or_insert_with(|| ScriptFallback {
                    script: script.to_string(),
                    language: language.map(str::to_string),
                    families: Vec::new(),
                });
                if !e.families.contains(&family) {
                    e.families.push(family);
                }
            }
            if let Some(e) = entry.filter(|e| !manifest.scripts.contains(e)) {
                manifest.scripts.push(e);
            }
        }
        for weight in [400.0, 700.0] {
            let desc = FontDesc {
                weight,
                italic: false,
                size: 16.0,
            };
            if let Some(f) = self.match_font(EMOJI, &desc) {
                let family = family_name_of(&f);
                add_face(self, &mut faces, &family, &f);
                manifest.emoji = Some(family);
            }
        }
        manifest.last_resort = self
            .match_font(
                STANDARD,
                &FontDesc {
                    weight: 400.0,
                    italic: false,
                    size: 16.0,
                },
            )
            .map(|f| family_name_of(&f));
        manifest.faces = faces;
        manifest
    }

    // ------------------------------------------------------------ answers

    /// Answers a batch of resolver queries (see `CoreTextRegistry::answer`).
    pub fn answer(
        &mut self,
        queries: &[crate::answers::Query],
    ) -> Result<crate::answers::Answers, RegistryError> {
        use crate::answers::Query;
        self.sync_system();
        for q in queries {
            if let Query::Fallback { primary: id, .. }
            | Query::EmAdvance { face: id, .. }
            | Query::SbixMetric { face: id, .. } = q
                && *id as usize >= self.faces.len()
            {
                return Err(RegistryError::UnknownFace(*id));
            }
        }
        Ok(crate::answers::answer_batch(self, queries))
    }

    // ------------------------------------------------------------ bytes and subsets

    pub fn blob(&self, key: &str) -> Option<FontBytes> {
        self.blobs.get(key).cloned()
    }

    pub fn subset(&mut self, key: &str, index: u32) -> Result<Arc<Vec<u8>>, RegistryError> {
        if let Some(s) = self.subsets.get(&(key.to_string(), index)) {
            return Ok(s.clone());
        }
        let data = self
            .blobs
            .get(key)
            .ok_or_else(|| RegistryError::UnknownBlob(key.to_string()))?;
        let (bytes, _) =
            crate::subset::metrics_subset(data.as_slice(), index).map_err(|source| {
                RegistryError::Subset {
                    blob: key.to_string(),
                    index,
                    source,
                }
            })?;
        let bytes = Arc::new(bytes);
        self.subsets.insert((key.to_string(), index), bytes.clone());
        Ok(bytes)
    }

    pub fn whole(&self, key: &str, index: u32) -> Result<Vec<u8>, RegistryError> {
        let data = self
            .blobs
            .get(key)
            .ok_or_else(|| RegistryError::UnknownBlob(key.to_string()))?;
        crate::subset::whole_face(data.as_slice(), index).map_err(|source| RegistryError::Subset {
            blob: key.to_string(),
            index,
            source,
        })
    }

    // ------------------------------------------------------------ faces

    fn file_bytes(&mut self, path: &Path) -> Option<(FontBytes, String)> {
        if let Some(f) = self.files.get(path) {
            return Some(f.clone());
        }
        let meta = std::fs::metadata(path).ok()?;
        let version = crate::file_version::FileVersion::read(&meta);
        let key = source_key(&path.to_string_lossy(), version.len, u128::from(version.modified));
        // Fonts under %WINDIR%\Fonts change only through an administrator's
        // install, which replaces them: those are mapped; others are read.
        let system = std::env::var_os("WINDIR")
            .is_some_and(|w| path.starts_with(PathBuf::from(w).join("Fonts")));
        let data = if system {
            let file = std::fs::File::open(path).ok()?;
            // SAFETY: only an administrator can change system font files.
            let map = unsafe { memmap2::Mmap::map(&file) }.ok()?;
            FontBytes::from_shared(Arc::new(MappedFont(map)))
        } else {
            FontBytes::new(std::fs::read(path).ok()?)
        };
        self.blobs.insert(key.clone(), data.clone());
        self.files
            .insert(path.to_path_buf(), (data.clone(), key.clone()));
        crate::system_fonts::note_read(path, version);
        Some((data, key))
    }

    fn font_bytes(&mut self, font: &IDWriteFont) -> Option<(FontBytes, u32, String)> {
        // SAFETY: a plain factory call on a live font.
        let face = unsafe { font.CreateFontFace() }.ok()?;
        let (path, index) = file_of(&face)?;
        let (data, blob) = self.file_bytes(&path)?;
        Some((data, index, blob))
    }

    fn intern_info(&mut self, info: FaceInfo, family: String) -> FaceId {
        let key = format!(
            "{}|{}|{}",
            info.typeface_key, info.synthetic_bold, info.synthetic_italic
        );
        if let Some(&id) = self.by_key.get(&key) {
            return id;
        }
        let id = self.faces.len() as FaceId;
        self.faces.push(Face { info, family });
        self.by_key.insert(key, id);
        id
    }

    /// The face of an installed font; DirectWrite's simulations become the
    /// face's synthetic bold and italic (Skia's DirectWrite typeface does the
    /// same, emboldening and skewing its glyphs).
    fn intern(&mut self, font: &IDWriteFont) -> Option<FaceId> {
        let (data, index, blob) = self.font_bytes(font)?;
        // SAFETY: plain getters on a live font.
        let simulations = unsafe { font.GetSimulations() };
        let face = unsafe { font.CreateFontFace() }.ok()?;
        let coords = coords_of(&face);
        let postscript_name = postscript_name_of(font);
        let info = FaceInfo {
            facts: FaceFacts::of(data.as_slice(), index),
            data,
            index,
            typeface_key: format!("{blob}:{index}|{coords:?}"),
            blob,
            coords,
            synthetic_bold: simulations.0 & DWRITE_FONT_SIMULATIONS_BOLD.0 != 0,
            synthetic_italic: simulations.0 & DWRITE_FONT_SIMULATIONS_OBLIQUE.0 != 0,
            custom: false,
            web: None,
            synthesized_hyphens: [None, None],
            fallback_key: (!postscript_name.is_empty()).then(|| postscript_name.clone()),
            postscript_name,
        };
        Some(self.intern_info(info, family_name_of(font)))
    }

    /// Skia's `matchFamilyStyle`: the family by name (any localized name),
    /// its first matching font for the weight and slope.
    fn match_font(&self, family: &str, desc: &FontDesc) -> Option<IDWriteFont> {
        let found = self.find_family(family)?;
        let weight = DWRITE_FONT_WEIGHT(desc.weight.round().clamp(1.0, 999.0) as i32);
        let style = if desc.italic {
            DWRITE_FONT_STYLE_ITALIC
        } else {
            DWRITE_FONT_STYLE_NORMAL
        };
        // SAFETY: a plain lookup on a live family.
        unsafe { found.GetFirstMatchingFont(weight, DWRITE_FONT_STRETCH_NORMAL, style) }.ok()
    }

    /// Blink's `GetFontPlatformData`: the family, then its alternate name.
    fn get_font_data(&mut self, family: &str, desc: &FontDesc) -> Option<FaceId> {
        let cache_key = (family.to_lowercase(), desc.weight.to_bits(), desc.italic);
        if let Some(v) = self.family_cache.get(&cache_key) {
            return *v;
        }
        let name = if is_system_ui(family) { SYSTEM_UI } else { family };
        let font = self
            .match_font(name, desc)
            .or_else(|| alternate_family(name).and_then(|a| self.match_font(a, desc)));
        let id = font.and_then(|f| self.intern(&f));
        self.family_cache.insert(cache_key, id);
        id
    }

    /// `IDWriteFontFallback::MapCharacters` for `text` in `language` (else
    /// the user's locale), substituting for `base_family` at `base`'s weight
    /// and slope.
    fn map_characters(
        &self,
        text: &str,
        language: &Option<&str>,
        base_family: &str,
        base: &IDWriteFont,
    ) -> Option<IDWriteFont> {
        let text: Vec<u16> = text.encode_utf16().collect();
        let len = text.len() as u32;
        let source: IDWriteTextAnalysisSource = OneString {
            text,
            locale: language.map(wide).unwrap_or_else(|| self.locale.clone()),
        }
        .into();
        let family = wide(base_family);
        let mut mapped_length = 0u32;
        let mut mapped = None;
        let mut scale = 1f32;
        // SAFETY: the source and family name outlive the call; out-pointers
        // are locals.
        unsafe {
            self.fallback
                .MapCharacters(
                    &source,
                    0,
                    len,
                    &self.collection,
                    PCWSTR(family.as_ptr()),
                    base.GetWeight(),
                    base.GetStyle(),
                    base.GetStretch(),
                    &mut mapped_length,
                    &mut mapped,
                    &mut scale,
                )
                .ok()?;
        }
        mapped.filter(|_| mapped_length > 0)
    }

    fn alternate_for_char(&mut self, desc: &FontDesc, ch: u32, primary: FaceId) -> Option<FaceId> {
        let c = char::from_u32(ch)?;
        let family = self.faces.get(primary as usize).map(|f| f.family.clone());
        let base_name = family.filter(|f| !f.is_empty()).unwrap_or_else(|| STANDARD.to_string());
        let base = self
            .match_font(&base_name, desc)
            .or_else(|| self.match_font(STANDARD, desc))?;
        let font = self.map_characters(c.encode_utf8(&mut [0; 4]), &None, &base_name, &base)?;
        // Skia asks for the substitute at the requested weight and slope.
        let family = family_name_of(&font);
        let font = self.match_font(&family, desc).unwrap_or(font);
        self.intern(&font)
    }

    /// An installed family's variable source: the first of its fonts with
    /// variations, read whole.
    fn installed_variable_source(&mut self, family: &str) -> Option<(FontBytes, String, u32)> {
        let found = self.find_family(family)?;
        for font in Self::family_fonts(&found) {
            // SAFETY: plain getters on a live font.
            let variable = unsafe { font.CreateFontFace() }
                .ok()
                .and_then(|f| f.cast::<IDWriteFontFace5>().ok())
                .is_some_and(|f| unsafe { f.HasVariations() }.as_bool());
            if variable {
                let (data, index, blob) = self.font_bytes(&font)?;
                return Some((data, blob, index));
            }
        }
        None
    }
}

impl Default for DirectWriteRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl FontResolver for DirectWriteRegistry {
    fn face(&self, id: FaceId) -> &FaceInfo {
        &self.faces[id as usize].info
    }

    fn family(&mut self, family: &str, desc: &FontDesc) -> Option<FaceId> {
        self.sync_system();
        if let Some(f) = self.project_face(family, desc) {
            return Some(f);
        }
        self.get_font_data(family, desc)
    }

    fn standard(&mut self, desc: &FontDesc) -> Option<FaceId> {
        self.sync_system();
        self.get_font_data(STANDARD, desc)
    }

    fn fallback_for_char(
        &mut self,
        desc: &FontDesc,
        ch: u32,
        primary: FaceId,
        emoji_presentation: bool,
    ) -> Option<FaceId> {
        self.sync_system();
        if emoji_presentation && let Some(f) = self.get_font_data(EMOJI, desc) {
            return Some(f);
        }
        self.alternate_for_char(desc, ch, primary)
    }

    fn last_resort(&mut self, desc: &FontDesc) -> Option<FaceId> {
        self.sync_system();
        self.get_font_data(STANDARD, desc)
            .or_else(|| self.get_font_data("Arial", desc))
    }

    fn variable_face(&mut self, family: &str) -> Option<FaceId> {
        self.sync_system();
        if let Some(v) = self.variable.get(family) {
            return *v;
        }
        let source = match self.sources.get(family) {
            Some((data, blob)) => Some((data.clone(), blob.clone(), 0)),
            None => self.installed_variable_source(family),
        };
        let face = source.map(|(data, blob, index)| {
            self.blobs.insert(blob.clone(), data.clone());
            let (postscript_name, _) = names_of(data.as_slice());
            let info = FaceInfo {
                facts: FaceFacts::of(data.as_slice(), index),
                typeface_key: format!("custom:{blob}:{index}:None"),
                data,
                index,
                blob,
                coords: Vec::new(),
                synthetic_bold: false,
                synthetic_italic: false,
                custom: true,
                web: None::<WebDescriptors>,
                synthesized_hyphens: [None, None],
                fallback_key: (!postscript_name.is_empty()).then(|| postscript_name.clone()),
                postscript_name,
            };
            self.intern_info(info, String::new())
        });
        self.variable.insert(family.to_string(), face);
        face
    }
}

/// The PostScript and subfamily names from a font's `name` table.
fn names_of(data: &[u8]) -> (String, String) {
    use read_fonts::{FontRef, TableProvider};
    let Ok(font) = FontRef::new(data) else {
        return Default::default();
    };
    let Ok(name) = font.name() else {
        return Default::default();
    };
    let get = |id: u16| {
        name.name_record()
            .iter()
            .filter(|r| r.name_id().to_u16() == id)
            .find_map(|r| r.string(name.string_data()).ok())
            .map(|s| s.chars().collect::<String>())
            .unwrap_or_default()
    };
    (get(6), get(2))
}

/// Sanitizes web font data as Blink does (OTS table selection).
fn sanitized_web_font(data: &[u8], index: u32) -> Result<(FontBytes, String), RegistryError> {
    let clean = crate::sanitize::sanitize(data, index).ok_or(RegistryError::NotAFont)?;
    let blob = content_key(&clean);
    Ok((FontBytes::new(clean), blob))
}
