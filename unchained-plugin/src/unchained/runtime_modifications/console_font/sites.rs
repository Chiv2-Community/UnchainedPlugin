//! Resolve only when the scrollback feature is requested. Failure leaves startup unaffected.
use anyhow::{ensure, Context, Result};
use binary_bloodhound::{BinaryMatcher, HasAddress};
use patternsleuth::MemoryTrait;
use unchained_macros_core::Patch;

pub(super) struct Sites {
    pub create: usize,
    pub get_large: usize,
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

// Decode both rel32 operands of the DefaultRegularFont construction call site.
unchained_macros_patternsleuth::define_custom_resolver!(CreateDefaultFont, {
    BinaryMatcher::capture_patterns(["48 8D 15 [ ?? ?? ?? ?? ] 48 8D 4C 24 ?? 48 8B 18 E8 ?? ?? ?? ?? 41 B9 ?? ?? ?? ?? 4C 8B C3 48 8B CF 48 8B 10 E8 [ ?? ?? ?? ?? ]"])?
        .with_context().try_map_filter(|(ctx, node)| {
            let name = ctx.image().memory.read_string(node.captures[0].rip4()?)?;
            if name != "DefaultRegularFont" { return Ok(None); }
            Ok(Some(node.captures[1].rip4()?))
        }).ensure_one()
});

impl Sites {
    pub fn resolve() -> Result<Self> {
        let image = patternsleuth::process::internal::read_image()?;
        patternsleuth::resolvers::eval(&image, |ctx| {
            Box::pin(async move {
                let measure = BinaryMatcher::patterns([MEASURE])?
                    .root_functions()
                    .ensure_one()
                    .resolve(ctx)
                    .await?;
                let draw = BinaryMatcher::patterns([DRAW])?
                    .root_functions()
                    .ensure_one()
                    .resolve(ctx)
                    .await?;
                ensure!(
                    measure.start == draw.start && measure.end == draw.end,
                    "font selections in different functions"
                );
                let start = measure.parent().address();
                let draw = draw.parent().address();
                let end = draw.checked_add(DRAW_LEN as u64).context("draw extent overflow")?;
                ensure!(
                    measure.start <= start && start + MEASURE_LEN as u64 <= draw && end <= measure.end,
                    "invalid scrollback patch extent"
                );
                let mem = &ctx.image().memory;
                // Confirm both call targets are the engine's simple font accessors.
                let getter = |site| -> Result<_> {
                    let addr = mem.rip4(site + 1)?;
                    let bytes = mem.array::<15>(addr)?;
                    ensure!(
                        bytes[..3] == [0x48, 0x8b, 0x05]
                            && ((bytes[7..10] == [0x48, 0x8b, 0x40] && bytes[11] == 0xc3)
                                || (bytes[7..10] == [0x48, 0x8b, 0x80] && bytes[14] == 0xc3)),
                        "unrecognized font getter"
                    );
                    Ok((addr, mem.rip4(addr + 3)?))
                };
                let (small, engine) = getter(start)?;
                let (large, other_engine) = getter(draw)?;
                ensure!(
                    engine == other_engine && small != large,
                    "font getters do not share engine"
                );
                let create = ctx.resolve(CreateDefaultFont::resolver()).await?.0;
                Ok(Self {
                    create: create as usize,
                    get_large: large as usize,
                    start: start as usize,
                    draw_offset: (draw - start) as usize,
                    original: mem.range(start..end)?.to_vec(),
                })
            })
        })
    }

    /// Called while the game thread is quiescent. Both edits are prepared and
    /// validated before either becomes visible to the renderer.
    pub unsafe fn apply(&self, font: usize) -> Result<()> {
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
        ensure!(
            std::slice::from_raw_parts(self.start as *const u8, original.len()) == original,
            "scrollback changed since resolution"
        );
        Patch::owned_bytes(0, bytes)
            .apply(self.start as u64, &mut crate::NativePatchWriter)
            .map_err(anyhow::Error::msg)
    }
}
