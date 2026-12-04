//! Atomic LJSON replacements serialized per destination file.
use super::model::{Ban, BanKey, ForcedExpiration};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    ops::Range,
    path::{Path, PathBuf},
};

pub const MAX_FILES: usize = 1024;
pub const MAX_ENTRIES: usize = 100_000;
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_DIRECTORY_BYTES: u64 = 64 * 1024 * 1024;
const MAX_LINE_BYTES: usize = 16 * 1024;
const MAX_DIAGNOSTICS: usize = 1024;

struct Source {
    bytes: Vec<u8>,
    records: Vec<Range<usize>>,
}

pub struct Loaded {
    pub files: BTreeMap<String, Vec<Ban>>,
    pub warnings: Vec<String>,
    sources: BTreeMap<String, Source>,
}

pub struct Updated {
    pub entries: Vec<Entry>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub file: String,
    pub ban: Ban,
}

#[derive(Clone, Debug)]
pub enum Change {
    Ban(Ban),
    Unban {
        key: BanKey,
        forced_expiration: ForcedExpiration,
    },
}

pub fn filename(suffix: &str) -> Result<String, String> {
    let device = suffix.split('.').next().unwrap_or_default().to_ascii_uppercase();
    if suffix.is_empty()
        || suffix.len() > 128
        || suffix.ends_with(['.', ' '])
        || suffix.chars().any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c))
        || matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (device.len() == 4
            && (device.starts_with("COM") || device.starts_with("LPT"))
            && matches!(device.as_bytes()[3], b'1'..=b'9'))
    {
        return Err("Saved directory suffix is not a safe ban-list filename".into());
    }
    Ok(format!("{suffix}.ljson"))
}

pub fn lock(directory: &Path, name: &str) -> Result<File, String> {
    // Atomic replacement changes the data file's identity. Keep its lock at a stable path.
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join(format!("{name}.lock")))
        .map_err(|_| "Cannot open ban-list lock")?;
    file.try_lock()
        .map_err(|_| format!("Ban list {name} is locked by another writer"))?;
    Ok(file)
}

fn error(file: &str, line: usize, reason: &str) -> String {
    format!("Ban list {file}, line {line}: {reason}")
}

pub fn read(directory: &Path) -> Result<Loaded, String> {
    let mut result = BTreeMap::new();
    let mut sources = BTreeMap::new();
    let mut warnings = Vec::new();
    let mut skipped = 0;
    let mut count = 0;
    let mut total_bytes = 0;
    for entry in fs::read_dir(directory).map_err(|_| "Cannot read ban-list directory")? {
        let entry = entry.map_err(|_| "Cannot read ban-list directory entry")?;
        let path = entry.path();
        if !path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("ljson")) {
            continue;
        }
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "Invalid ban-list filename")?;
        if !entry.file_type().map_err(|_| "Cannot inspect ban list")?.is_file() {
            return Err(format!("Ban list {name} is not a regular file"));
        }
        if result.len() >= MAX_FILES {
            return Err("Too many ban-list files".into());
        }
        let mut bytes = Vec::new();
        File::open(&path)
            .map_err(|_| format!("Cannot open ban list {name}"))?
            .take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| format!("Cannot read ban list {name}"))?;
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err(format!("Ban list {name} exceeds size limit"));
        }
        total_bytes += bytes.len() as u64;
        if total_bytes > MAX_DIRECTORY_BYTES {
            return Err("Ban-list directory exceeds size limit".into());
        }
        let mut bans = Vec::new();
        let mut records = Vec::new();
        let mut offset = 0;
        for (line, raw) in bytes.split_inclusive(|byte| *byte == b'\n').enumerate() {
            let span = offset..offset + raw.len();
            offset = span.end;
            let parsed = (|| {
                if raw.len() > MAX_LINE_BYTES + usize::from(raw.ends_with(b"\n")) {
                    return Err("record exceeds size limit");
                }
                let text = std::str::from_utf8(raw).map_err(|_| "record is not UTF-8")?;
                if text.trim().is_empty() {
                    return Ok(None);
                }
                let mut ban: Ban = serde_json::from_str(text).map_err(|_| "invalid JSON record")?;
                ban.normalize()?;
                Ok(Some(ban))
            })();
            match parsed {
                Ok(Some(ban)) => {
                    count += 1;
                    if count > MAX_ENTRIES {
                        return Err("Too many ban records".into());
                    }
                    bans.push(ban);
                    records.push(span);
                }
                Ok(None) => {}
                Err(reason) => {
                    skipped += 1;
                    if warnings.len() < MAX_DIAGNOSTICS {
                        warnings.push(error(&name, line + 1, reason));
                    }
                }
            }
        }
        sources.insert(name.clone(), Source { bytes, records });
        result.insert(name, bans);
    }
    warnings.sort();
    if skipped > MAX_DIAGNOSTICS {
        warnings.push(format!(
            "{} additional malformed ban-list lines skipped",
            skipped - MAX_DIAGNOSTICS
        ));
    }
    Ok(Loaded {
        files: result,
        warnings,
        sources,
    })
}

pub fn entries(files: &BTreeMap<String, Vec<Ban>>) -> Vec<Entry> {
    let mut entries: Vec<_> = files
        .iter()
        .flat_map(|(file, bans)| {
            bans.iter().map(move |ban| Entry {
                file: file.clone(),
                ban: ban.clone(),
            })
        })
        .collect();
    entries.sort_by(|a, b| {
        b.ban
            .time_of_ban
            .cmp(&a.ban.time_of_ban)
            .then_with(|| a.file.cmp(&b.file))
    });
    entries
}

pub fn apply(files: &mut BTreeMap<String, Vec<Ban>>, own_file: &str, changes: &[Change]) {
    for change in changes {
        match change {
            Change::Ban(ban) => {
                let records = files.entry(own_file.to_owned()).or_default();
                // Makes retries after an ambiguous write idempotent.
                if !records.iter().any(|existing| {
                    existing.time_of_ban == ban.time_of_ban
                        && existing.ban_type == ban.ban_type
                        && existing.offender == ban.offender
                        && existing.banned_by == ban.banned_by
                        && existing.reason == ban.reason
                        && existing.ban_duration == ban.ban_duration
                }) {
                    records.push(ban.clone());
                }
            }
            Change::Unban { key, forced_expiration } => {
                for ban in files.values_mut().flatten().filter(|ban| {
                    ban.key().as_ref() == Some(key)
                        && ban.time_of_ban <= forced_expiration.date
                        && ban.is_active(forced_expiration.date)
                }) {
                    // Retain the audit record while ending enforcement.
                    ban.forced_expiration = Some(forced_expiration.clone());
                }
            }
        }
    }
}

fn encode(bans: &[Ban], source: Option<&Source>) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let mut offset = 0;
    for (index, ban) in bans.iter().enumerate() {
        if let Some((source, span)) = source.and_then(|source| source.records.get(index).map(|span| (source, span))) {
            // Only replace valid record spans; preserve malformed/blank input verbatim.
            bytes.extend_from_slice(&source.bytes[offset..span.start]);
            offset = span.end;
        } else if let Some(source) = source {
            bytes.extend_from_slice(&source.bytes[offset..]);
            offset = source.bytes.len();
        }
        if !bytes.is_empty() && !bytes.ends_with(b"\n") {
            bytes.push(b'\n');
        }
        let line = serde_json::to_vec(ban).map_err(|_| "Cannot encode ban record")?;
        if line.len() > MAX_LINE_BYTES {
            return Err("Ban record exceeds size limit".into());
        }
        bytes.extend_from_slice(&line);
        bytes.push(b'\n');
    }
    if let Some(source) = source {
        bytes.extend_from_slice(&source.bytes[offset..]);
    }
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err("Ban list exceeds size limit".into());
    }
    Ok(bytes)
}

fn write(directory: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    let temporary = directory.join(format!(".{name}.{}.tmp", std::process::id()));
    let result = (|| -> io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, directory.join(name))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result.map_err(|_| format!("Cannot save ban list {name}"))
}

pub fn update(directory: &Path, own_file: &str, changes: &[Change]) -> Result<Updated, String> {
    let mut targets = BTreeSet::new();
    if changes.iter().any(|change| matches!(change, Change::Ban(_))) {
        targets.insert(own_file.to_owned());
    }
    if changes.iter().any(|change| matches!(change, Change::Unban { .. })) {
        let snapshot = read(directory)?;
        let mut proposed = snapshot.files.clone();
        apply(&mut proposed, own_file, changes);
        targets.extend(proposed.into_iter().filter_map(|(name, bans)| {
            (snapshot.files.get(&name) != Some(&bans)).then_some(name)
        }));
    }
    let _locks = targets.iter().map(|name| lock(directory, name)).collect::<Result<Vec<_>, _>>()?;
    // Plan again under the locks so another writer's changes aren't overwritten.
    let original = read(directory)?;
    if changes.is_empty() {
        return Ok(Updated { entries: entries(&original.files), warnings: original.warnings });
    }
    let mut next = original.files.clone();
    apply(&mut next, own_file, changes);
    if next.len() > MAX_FILES || next.values().map(Vec::len).sum::<usize>() > MAX_ENTRIES {
        return Err("Ban-list capacity exceeded".into());
    }
    // Validate every output before replacing any file.
    let mut encoded = BTreeMap::new();
    let mut total_bytes = 0u64;
    for (name, bans) in &next {
        let source = original.sources.get(name);
        if original.files.get(name) == Some(bans) {
            total_bytes += source.map_or(0, |s| s.bytes.len() as u64);
        } else {
            if !targets.contains(name) {
                return Err("Ban-list targets changed; retry required".into());
            }
            let bytes = encode(bans, source)?;
            total_bytes += bytes.len() as u64;
            encoded.insert(name, bytes);
        }
    }
    if total_bytes > MAX_DIRECTORY_BYTES {
        return Err("Ban-list directory exceeds size limit".into());
    }
    for (name, bytes) in encoded {
        write(directory, name, &bytes)?;
    }
    Ok(Updated {
        entries: entries(&next),
        warnings: original.warnings,
    })
}

pub fn directory(override_folder: Option<&Path>) -> Option<PathBuf> {
    if let Some(folder) = override_folder {
        return Some(folder.to_path_buf());
    }
    Some(
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
            .join("Chivalry 2")
            .join("unchained")
            .join("hosting")
            .join("ban-lists"),
    )
}
