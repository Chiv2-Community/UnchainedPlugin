//! Find marker instances in unversioned cooked UE 4.25 packages without reading
//! object payloads. Resolve classes directly from the import and export tables
//! at the offsets in the package summary.

use std::borrow::Cow;

struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let (bytes, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(bytes)
    }

    fn i32(&mut self) -> Option<i32> {
        Some(i32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    /// Name/string entry: int32 len then the characters. A positive len counts
    /// bytes; a negative len counts UTF-16 code units (2 bytes each).
    /// A trailing NUL (part of the stored length) is stripped.
    fn name_string(&mut self) -> Option<Cow<'a, str>> {
        let len = self.i32()?;
        let wide = len < 0;
        let chars = len.unsigned_abs() as usize;
        let byte_len = if wide { chars.checked_mul(2)? } else { chars };
        let bytes = self.take(byte_len)?;
        if !wide {
            let end = bytes.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
            return Some(String::from_utf8_lossy(&bytes[..end]));
        }
        let units = bytes.as_chunks::<2>().0.iter().copied().map(u16::from_le_bytes);
        let mut text: String = char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect();
        text.truncate(text.trim_end_matches('\0').len());
        Some(Cow::Owned(text))
    }
}

/// Smallest serialized size of one name entry (empty string + hash), one import
/// and one export. Used to reject table counts the file cannot hold.
const MIN_NAME_ENTRY: usize = 8;
const IMPORT_ENTRY: usize = 28;
const EXPORT_ENTRY: usize = 104;

/// Turns a table count read from the header into a usable length, or `None`
/// when the file is too small to hold that many entries. The counts come from
/// third-party paks, so they must not size an allocation unchecked.
fn table_len(count: i32, entry_size: usize, data_len: usize) -> Option<usize> {
    let count = count.max(0) as usize;
    (count.checked_mul(entry_size)? <= data_len).then_some(count)
}

struct Header<'a> {
    names: Vec<Cow<'a, str>>,
    imports: &'a [[u8; IMPORT_ENTRY]],
    exports: &'a [[u8; EXPORT_ENTRY]],
}

impl Header<'_> {
    fn markers(&self) -> impl Iterator<Item = (&str, &str, MarkerKind)> {
        // ObjectName follows two FNames and an outer index in imports, four indices in exports.
        let name = |bytes: &[u8]| {
            let index = i32::from_le_bytes(*bytes.first_chunk()?) as usize;
            self.names.get(index).map(Cow::as_ref)
        };
        self.exports.iter().filter_map(move |export| {
            let object = name(&export[16..]).unwrap_or_default();
            if object.starts_with("Default__") { return None; }
            // FPackageIndex is one-based, negative for imports and positive for exports.
            let class = match i32::from_le_bytes(*export.first_chunk()?) {
                0 => return None,
                i if i < 0 => name(&self.imports.get((-1 - i) as usize)?[20..])?,
                i => name(&self.exports.get((i - 1) as usize)?[16..])?,
            };
            Some((object, class, marker_kind(class)?))
        })
    }
}

fn table<const N: usize>(data: &[u8], offset: i32, count: i32) -> Option<&[[u8; N]]> {
    let count = table_len(count, N, data.len())?;
    if offset <= 0 || count == 0 { return Some(&[]); }
    data.get(offset as usize..)?.as_chunks::<N>().0.get(..count)
}

fn parse_headers(data: &[u8]) -> Option<Header<'_>> {
    let mut p = Cursor(data);
    if p.i32()? as u32 != 0x9E2A83C1 || !matches!(p.i32()?, -6 | -7) {
        return None;
    }
    p.take(12)?; // UE3, UE4 and licensee versions
    let custom = p.i32()?.max(0) as usize;
    p.take(custom.checked_mul(20)?)?; // FCustomVersion
    p.i32()?; // header size
    p.name_string()?; // folder
    let has_editor_data = p.i32()? as u32 & 0x8000_0000 == 0;

    let name_count = p.i32()?;
    let name_offset = p.i32()?;
    if has_editor_data {
        p.name_string()?; // localization id
    }
    p.take(8)?; // gatherable text count and offset
    let export_count = p.i32()?;
    let export_offset = p.i32()?;
    let import_count = p.i32()?;
    let import_offset = p.i32()?;

    let name_count = table_len(name_count, MIN_NAME_ENTRY, data.len())?;
    let imports = table(data, import_offset, import_count)?;
    let exports = table(data, export_offset, export_count)?;
    let mut names = Vec::new();
    if name_offset > 0 && name_count > 0 {
        let mut p = Cursor(data.get(name_offset as usize..)?);
        for _ in 0..name_count {
            names.push(p.name_string()?);
            p.i32()?; // hash
        }
    }
    Some(Header { names, imports, exports })
}

/// Which marker data asset an instance class belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkerKind {
    /// `DA_ModMarker_C` (deprecated, hard references).
    ModMarkerV1,
    /// `DA_ModMarker_V2_C` (soft references).
    ModMarkerV2,
    /// `DA_MapInfo_C`.
    MapInfo,
    /// `DA_MapMarker_V2_C`.
    MapMarkerV2,
}

/// Maps an instance class name (e.g. `DA_ModMarker_V2_C`) to its marker kind.
/// Case-insensitive, tolerating the `_C`/`_c` class suffix and trailing NUL.
/// The match is exact, so V1 and V2 never shadow each other.
pub fn marker_kind(class_name: &str) -> Option<MarkerKind> {
    let name = class_name.trim_end_matches('\0').trim_end();
    let base = name.strip_suffix("_C").or_else(|| name.strip_suffix("_c")).unwrap_or(name);
    [
        ("DA_ModMarker", MarkerKind::ModMarkerV1),
        ("DA_ModMarker_V2", MarkerKind::ModMarkerV2),
        ("DA_MapInfo", MarkerKind::MapInfo),
        ("DA_MapMarker_V2", MarkerKind::MapMarkerV2),
    ].into_iter().find_map(|(name, kind)| base.eq_ignore_ascii_case(name).then_some(kind))
}

/// Returns one `(instance_name, class_name)` per marker instance found in the
/// package header (`instance_name` is the export object name, `class_name` is
/// e.g. `DA_ModMarker_C`). Empty if the package contains no marker instance.
pub fn marker_instances(data: &[u8]) -> Vec<(String, String)> {
    let Some(header) = parse_headers(data) else { return Vec::new() };
    header.markers().map(|(object, class, _)| (object.into(), class.into())).collect()
}

/// True if the package contains at least one marker instance.
pub fn is_marker_package(data: &[u8]) -> bool {
    parse_headers(data).is_some_and(|header| header.markers().next().is_some())
}

/// Number of marker instances per kind in one package header.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MarkerCounts {
    pub mod_markers_v1: usize,
    pub mod_markers_v2: usize,
    pub map_infos: usize,
    pub map_markers_v2: usize,
}

impl MarkerCounts {
    /// True if the package holds at least one marker instance of any kind.
    pub fn any(&self) -> bool {
        self.mod_markers_v1 + self.mod_markers_v2 + self.map_infos + self.map_markers_v2 > 0
    }
}

/// Counts the marker instances of each kind in the package header.
pub fn marker_counts(data: &[u8]) -> MarkerCounts {
    let mut counts = MarkerCounts::default();
    let Some(header) = parse_headers(data) else { return counts };
    for (_, _, kind) in header.markers() {
        match kind {
            MarkerKind::ModMarkerV1 => counts.mod_markers_v1 += 1,
            MarkerKind::ModMarkerV2 => counts.mod_markers_v2 += 1,
            MarkerKind::MapInfo => counts.map_infos += 1,
            MarkerKind::MapMarkerV2 => counts.map_markers_v2 += 1,
        }
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        let path = format!("{}/test-resources/cooked_header/{}", env!("CARGO_MANIFEST_DIR"), name);
        std::fs::read(path).expect("fixture should exist")
    }

    #[test]
    fn detects_da_modmarker_instance() {
        let data = fixture("NihiMaps_Marker.uasset");
        let hits = marker_instances(&data);
        assert!(
            hits.iter().any(|(_, c)| marker_kind(c) == Some(MarkerKind::ModMarkerV1)),
            "expected a marker instance, got {:?}",
            hits
        );
    }

    #[test]
    fn detects_da_mapinfo_instance() {
        let data = fixture("NihiMaps_MapInfo.uasset");
        let hits = marker_instances(&data);
        assert!(
            hits.iter().any(|(_, c)| marker_kind(c) == Some(MarkerKind::MapInfo)),
            "expected a DA_MapInfo instance, got {:?}",
            hits
        );
    }

    #[test]
    fn not_a_marker_package_returns_empty() {
        // A name table alone (truncated/non-package) must not panic and returns empty.
        let data = vec![0u8; 0];
        assert!(marker_instances(&data).is_empty());
        assert!(!is_marker_package(&data));
    }
    /// Byte offsets of the table counts in a `synthetic_package_with` header
    /// (tag 4 + version 4 + 16 + header size 4 + folder name 9 + flags 4 = 41).
    const SYNTHETIC_NAME_COUNT_AT: usize = 41;
    const SYNTHETIC_EXPORT_COUNT_AT: usize = 57;
    const SYNTHETIC_IMPORT_COUNT_AT: usize = 65;

    /// Builds a minimal cooked header with one export named `instance` whose
    /// class is an import named `class_name` (how a marker instance references
    /// a Blueprint class that lives in another package).
    fn synthetic_package(instance: &str, class_name: &str) -> Vec<u8> {
        synthetic_package_with(&["None", class_name, instance], &[1], &[(-1, 2)])
    }

    /// Builds a minimal cooked header. `imports` lists the name index of each
    /// import's object name; `exports` lists `(class_index, name index)` per
    /// export, with `class_index` as an FPackageIndex (negative = import,
    /// positive = export). Non-ASCII names are stored as UTF-16.
    fn synthetic_package_with(names: &[&str], imports: &[i32], exports: &[(i32, i32)]) -> Vec<u8> {
        fn name(out: &mut Vec<u8>, s: &str) {
            if s.is_ascii() {
                out.extend(((s.len() + 1) as i32).to_le_bytes());
                out.extend(s.as_bytes());
                out.push(0);
            } else {
                let units: Vec<u16> = s.encode_utf16().chain([0]).collect();
                out.extend((-(units.len() as i32)).to_le_bytes());
                for unit in units {
                    out.extend(unit.to_le_bytes());
                }
            }
        }
        let mut out = Vec::new();
        out.extend(0x9E2A83C1u32.to_le_bytes());
        out.extend((-7i32).to_le_bytes());
        out.extend([0u8; 16]); // ue3, ue4, licensee, custom version count
        out.extend(0i32.to_le_bytes()); // total header size
        name(&mut out, "None"); // folder name
        out.extend(0x8000_0000u32.to_le_bytes()); // PKG_FilterEditorOnly
        out.extend((names.len() as i32).to_le_bytes());
        let name_offset_at = out.len();
        out.extend([0u8; 12]); // name offset, gatherable count + offset
        out.extend((exports.len() as i32).to_le_bytes());
        let export_offset_at = out.len();
        out.extend([0u8; 4]);
        out.extend((imports.len() as i32).to_le_bytes());
        let import_offset_at = out.len();
        out.extend([0u8; 4]);

        let patch = |out: &mut Vec<u8>, at: usize| {
            let here = (out.len() as i32).to_le_bytes();
            out[at..at + 4].copy_from_slice(&here);
        };
        patch(&mut out, name_offset_at);
        for n in names {
            name(&mut out, n);
            out.extend(0u32.to_le_bytes()); // hash
        }
        patch(&mut out, import_offset_at);
        for object_name in imports {
            out.extend([0u8; 16]); // class package + class name refs
            out.extend(0i32.to_le_bytes()); // outer
            out.extend(object_name.to_le_bytes());
            out.extend(0i32.to_le_bytes());
        }
        patch(&mut out, export_offset_at);
        for (class_index, object_name) in exports {
            let entry_start = out.len();
            out.extend(class_index.to_le_bytes());
            out.extend([0u8; 12]); // super, template, outer
            out.extend(object_name.to_le_bytes());
            out.extend(0i32.to_le_bytes());
            // flags, serial size + offset, 3 bools, guid, package flags, 2 bools, 5 deps
            out.extend([0u8; 4 + 8 + 8 + 12 + 16 + 4 + 8 + 20]);
            assert_eq!(out.len() - entry_start, EXPORT_ENTRY);
        }
        out
    }

    #[test]
    fn synthetic_count_offsets_match_the_builder() {
        let data = synthetic_package_with(&["None", "A", "B"], &[1, 1], &[(-1, 2)]);
        let count_at = |at: usize| i32::from_le_bytes(data[at..at + 4].try_into().unwrap());
        assert_eq!(count_at(SYNTHETIC_NAME_COUNT_AT), 3);
        assert_eq!(count_at(SYNTHETIC_EXPORT_COUNT_AT), 1);
        assert_eq!(count_at(SYNTHETIC_IMPORT_COUNT_AT), 2);
    }

    #[test]
    fn finds_a_marker_that_is_not_the_first_export() {
        // The Blueprint class is defined in the same package (export 1) and the
        // marker instance (export 2) points at it with a positive class index.
        let data = synthetic_package_with(
            &["None", "BlueprintGeneratedClass", "DA_ModMarker_V2_C", "Quarry_ModMarker"],
            &[1],
            &[(-1, 2), (1, 3)],
        );
        assert_eq!(
            marker_instances(&data),
            vec![("Quarry_ModMarker".to_string(), "DA_ModMarker_V2_C".to_string())]
        );
        assert_eq!(marker_counts(&data), MarkerCounts { mod_markers_v2: 1, ..Default::default() });
    }

    #[test]
    fn resolves_forward_and_imported_classes_in_export_order() {
        let data = synthetic_package_with(
            &["None", "DA_MapInfo_C", "DA_ModMarker_V2_C", "Quarry", "Map"],
            &[1],
            &[(3, 3), (-1, 4), (0, 2)],
        );
        assert_eq!(marker_instances(&data), [
            ("Quarry".into(), "DA_ModMarker_V2_C".into()),
            ("Map".into(), "DA_MapInfo_C".into()),
        ]);
        assert!(is_marker_package(&data));
        assert_eq!(marker_counts(&data), MarkerCounts { mod_markers_v2: 1, map_infos: 1, ..Default::default() });
        assert!(!is_marker_package(&data[..data.len() - 1]));
    }

    #[test]
    fn class_definition_package_is_not_a_marker_package() {
        let data = synthetic_package_with(
            &["None", "BlueprintGeneratedClass", "DA_ModMarker_V2_C", "Default__DA_ModMarker_V2_C"],
            &[1],
            &[(-1, 2), (1, 3)],
        );
        assert!(marker_instances(&data).is_empty());
        assert!(!marker_counts(&data).any());
    }

    #[test]
    fn reads_utf16_names_of_odd_and_even_length() {
        // "Mä" + NUL is 3 UTF-16 units, "Märk" + NUL is 5, "Mäh" + NUL is 4.
        for instance in ["Mä", "Märk", "Mäh"] {
            let data = synthetic_package(instance, "DA_ModMarker_C");
            assert_eq!(
                marker_instances(&data),
                vec![(instance.to_string(), "DA_ModMarker_C".to_string())]
            );
        }
    }

    #[test]
    fn truncated_utf16_name_is_skipped_without_panicking() {
        let mut data = synthetic_package("Mä", "DA_ModMarker_C");
        // Leave both fixed-size tables intact but point the name table at a
        // UTF-16 entry missing the last byte of its terminator.
        let offset = data.len() as i32;
        let at = SYNTHETIC_NAME_COUNT_AT + 4;
        data[at..at + 4].copy_from_slice(&offset.to_le_bytes());
        data.extend((-2i32).to_le_bytes());
        data.extend([b'M', 0, 0]);
        assert!(parse_headers(&data).is_none());
        assert!(marker_instances(&data).is_empty());
    }

    #[test]
    fn oversized_table_counts_are_rejected() {
        for count_at in [SYNTHETIC_NAME_COUNT_AT, SYNTHETIC_EXPORT_COUNT_AT, SYNTHETIC_IMPORT_COUNT_AT] {
            let mut data = synthetic_package("Thing_Marker", "DA_ModMarker_C");
            data[count_at..count_at + 4].copy_from_slice(&i32::MAX.to_le_bytes());
            assert!(parse_headers(&data).is_none());
            assert!(!marker_counts(&data).any());
        }
        assert_eq!(table_len(3, 8, 24), Some(3));
        assert_eq!(table_len(4, 8, 24), None);
        assert_eq!(table_len(-5, 8, 24), Some(0));
    }

    #[test]
    fn marker_kind_keeps_versions_apart() {
        assert_eq!(marker_kind("DA_ModMarker_C"), Some(MarkerKind::ModMarkerV1));
        assert_eq!(marker_kind("DA_ModMarker_V2_C"), Some(MarkerKind::ModMarkerV2));
        assert_eq!(marker_kind("da_modmarker_v2_c\0"), Some(MarkerKind::ModMarkerV2));
        assert_eq!(marker_kind("DA_MapInfo_C"), Some(MarkerKind::MapInfo));
        assert_eq!(marker_kind("DA_MapMarker_V2_C"), Some(MarkerKind::MapMarkerV2));
        assert_eq!(marker_kind("DA_ModMarker_V3_C"), None);
        assert_eq!(marker_kind("DA_MapMarker_C"), None);
    }

    #[test]
    fn counts_v2_marker_instances() {
        let data = synthetic_package("Quarry_ModMarker", "DA_ModMarker_V2_C");
        assert_eq!(
            marker_instances(&data),
            vec![("Quarry_ModMarker".to_string(), "DA_ModMarker_V2_C".to_string())]
        );
        let counts = marker_counts(&data);
        assert_eq!(counts, MarkerCounts { mod_markers_v2: 1, ..Default::default() });
        assert!(counts.any());

        let data = synthetic_package("Quarry_MapMarker", "DA_MapMarker_V2_C");
        assert_eq!(marker_counts(&data), MarkerCounts { map_markers_v2: 1, ..Default::default() });
    }

    #[test]
    fn real_v1_fixtures_count_as_v1_only() {
        let counts = marker_counts(&fixture("NihiMaps_Marker.uasset"));
        assert!(counts.mod_markers_v1 > 0);
        assert_eq!(counts.mod_markers_v2, 0);
        assert!(marker_counts(&fixture("NihiMaps_MapInfo.uasset")).map_infos > 0);
        assert!(!marker_counts(&synthetic_package("Thing", "SomeOther_C")).any());
    }
}
