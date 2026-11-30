//! Locate the two checked edits within the registered scrollback function.
use anyhow::{ensure, Context, Result};
use binary_bloodhound::BinaryMatcher;

use unchained_macros_core::CheckedEdit;

pub(super) struct Sites {
    start: usize,
    draw_offset: usize,
    original: Vec<u8>,
}

// Both patterns start at CALL rel32. Only the call displacements and the canvas
// field offset may vary; the replacement depends on the registers and stack slots.
const MEASURE: &str = "E8 ?? ?? ?? ?? 49 8B 8F ?? ?? ?? ?? 4C 8B E0 F3 44 0F 10 25";
const DRAW: &str = "E8 ?? ?? ?? ?? 48 8D 54 24 50 48 89 74 24 50 48 8D 4D 00 48 C7 44 24 58 00 00 00 00 48 8B D8";
const MEASURE_LEN: usize = 15;
const DRAW_LEN: usize = 31;

unchained_macros_patternsleuth::define_custom_resolver!(ConsoleScrollback, using unchained_sdk::PlatformType, |_platform| {
    BinaryMatcher::patterns([MEASURE])?
        .root_functions()
        .addresses()
        .ensure_one()
});

impl Sites {
    pub unsafe fn locate(base: u64) -> Result<Self> {
        use patternsleuth::scanner::{scan_pattern, Pattern};
        use unchained_sdk::Chivalry2::Engine::UEngine;
        use windows::Win32::System::Diagnostics::Debug::RtlLookupFunctionEntry;
        let mut module = 0;
        let extent = RtlLookupFunctionEntry(base, &mut module, None)
            .as_ref()
            .context("no scrollback unwind entry")?;
        ensure!(
            base == module + u64::from(extent.BeginAddress) && extent.EndAddress > extent.BeginAddress,
            "invalid scrollback entry"
        );
        let original =
            std::slice::from_raw_parts(base as *const u8, (extent.EndAddress - extent.BeginAddress) as usize);
        let patterns = [Pattern::new(MEASURE)?, Pattern::new(DRAW)?];
        let matches = scan_pattern(&[&patterns[0], &patterns[1]], base as usize, original);
        let ([measure], [draw]) = (matches[0].as_slice(), matches[1].as_slice()) else {
            anyhow::bail!("scrollback edit sites missing or ambiguous")
        };
        let (m, d) = (*measure - base as usize, *draw - base as usize);
        ensure!(
            m + MEASURE_LEN <= d && d + DRAW_LEN <= original.len(),
            "invalid scrollback ranges"
        );
        let target = |offset| {
            (base + offset as u64 + 5).checked_add_signed(i64::from(i32::from_le_bytes(
                original[offset + 1..offset + 5].try_into().unwrap(),
            )))
        };
        ensure!(
            target(m)
                == UEngine::__UNCHAINED_TARGET_GetSmallFont
                    .binding()
                    .entry_address()
                    .map(|p| p.get() as u64)
                && target(d)
                    == UEngine::__UNCHAINED_TARGET_GetLargeFont
                        .binding()
                        .entry_address()
                        .map(|p| p.get() as u64),
            "unexpected scrollback callees"
        );
        Ok(Self {
            start: m,
            draw_offset: d - m,
            original: original[m..d + DRAW_LEN].to_vec(),
        })
    }
    /// Called while the game thread is quiescent. Both edits are prepared and
    /// validated before either becomes visible to the renderer.
    pub fn edits(&self, font: usize) -> Result<Vec<CheckedEdit>> {
        let original = &self.original;
        let at = self.draw_offset;
        let displacement = i32::try_from(at + 2 - 7)?;
        let mut bytes = original.clone();
        let d = &mut bytes[at..at + DRAW_LEN];
        d.fill(0x90);
        d[..2].copy_from_slice(&[0x48, 0xbb]); // mov rbx, font
        d[2..10].copy_from_slice(&font.to_le_bytes());
        d[10..24].copy_from_slice(&original[at + 5..at + 19]);
        // Zero the FString count/capacity explicitly; RAX is overwritten by the next call.
        d[24..31].copy_from_slice(&[0x31, 0xc0, 0x48, 0x89, 0x44, 0x24, 0x58]);
        let m = &mut bytes[..MEASURE_LEN];
        m.fill(0x90);
        m[..3].copy_from_slice(&[0x4c, 0x8b, 0x25]); // mov r12,[rip+font literal]
        m[3..7].copy_from_slice(&displacement.to_le_bytes());
        m[7..14].copy_from_slice(&original[5..12]); // keep canvas field access
        Ok([at..at + DRAW_LEN, 0..MEASURE_LEN]
            .into_iter()
            .map(|range| CheckedEdit {
                offset: (self.start + range.start) as u64,
                expected: original[range.clone()].to_vec(),
                replacement: bytes[range].to_vec(),
            })
            .collect())
    }
}
