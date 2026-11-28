use std::collections::HashMap;

use unchained_macros_patternsleuth::ScanRoot;

use std::process;
use anyhow::{Context, Result};
use unchained_sdk::PlatformType;
use unchained_macros_patternsleuth::SelectorContextExt;

pub fn scan(platform: PlatformType, resolvers_to_scan: Vec<&'static ScanRoot>) -> Result<HashMap<String, u64>> {
    let pid = process::id() as i32;


    if resolvers_to_scan.is_empty() {
        sinfo!("All signatures already found");
        return Ok(HashMap::new());
    }

    sinfo!("Scanning for {} missing signatures", resolvers_to_scan.len());
    resolvers_to_scan.iter().for_each(|res| sinfo!("  {}", res.name));

    let exe = patternsleuth::process::internal::read_image()
        .context("Failed to read image")?;

    let game_name = std::env::current_exe()
        .ok()
        .and_then(|path| path.file_name().map(|name| name.to_string_lossy().into_owned()))
        .map(|name| format!("{} (PID={})", name, pid))
        .unwrap_or_else(|| format!("PID={}", pid));

    sdebug!("GAME '{:?}' '{:x?}'", game_name, exe.base_address);

    let resolution = tracing::info_span!("scan", game = game_name)
        .in_scope(|| platform.resolve_many(&exe, &resolvers_to_scan));

    let mut offsets = HashMap::new();
    for (resolver, result) in resolvers_to_scan.iter().zip(resolution) {
        let address = match result {
            Ok(address) => address,
            Err(error) if unchained_macros_core::has_value_binding::<unchained_macros_patternsleuth::PatternsleuthResolver<PlatformType>>(resolver.name) => {
                anyhow::bail!("Required native value {} could not be resolved: {error}", resolver.name);
            }
            Err(error) => { swarn!("Could not resolve {}: {error}", resolver.name); continue; }
        };
        let rva = relative_address(address, exe.base_address as u64)
            .with_context(|| format!("Invalid address for {}", resolver.name))?;
        sinfo!("{}: {address:#x} (RVA {rva:#x})", resolver.name);
        offsets.insert(resolver.name.to_string(), rva);
    }

    for p in unchained_macros_patternsleuth::OffsetProvider::for_selector::<PlatformType>() {
        let map: HashMap<String, u64> = (p.map)();
        sinfo!("Offset Registry '{}': {} entries", p.name, map.len());
        for (k, v) in map.iter() {
            sinfo!("  '{}' => 0x{:x}", k, v);
        }
        offsets.extend(map.into_iter());
    }

    Ok(offsets)
}

fn relative_address(address: u64, base: u64) -> Result<u64> {
    address.checked_sub(base).with_context(|| format!("Address {address:#x} is below image base {base:#x}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cache_offsets_preserve_high_bits_and_reject_underflow() {
        let base = 0x140000000;
        assert_eq!(relative_address(base + 0x10000001, base).unwrap(), 0x10000001);
        assert!(relative_address(base - 1, base).is_err());
    }
}
