//! Client-only PoC for the two verified 2.11.4 scrollback sites. Game thread at engine init return.
use anyhow::{ensure, Context, Result};
use unchained_sdk::{
    current_platform,
    Chivalry2::Engine::{EFindName, FName, FString, GUObjectArray, UClass, UObject},
    PlatformType,
};
use windows::Win32::System::{
    Diagnostics::Debug::FlushInstructionCache,
    Memory::{VirtualProtect, PAGE_EXECUTE_READWRITE, PAGE_PROTECTION_FLAGS},
    Threading::GetCurrentProcess,
};

const MEASURE: usize = 0x3713f78;
const DRAW: usize = 0x3714143;
const MEASURE_BYTES: [u8; 15] = [
    0xe8, 0xb3, 0x28, 0xfc, 0xff, 0x49, 0x8b, 0x8f, 0x68, 2, 0, 0, 0x4c, 0x8b, 0xe0,
];
const DRAW_BYTES: [u8; 31] = [
    0xe8, 8, 0x20, 0xfc, 0xff, 0x48, 0x8d, 0x54, 0x24, 0x50, 0x48, 0x89, 0x74, 0x24, 0x50, 0x48, 0x8d, 0x4d, 0, 0x48,
    0xc7, 0x44, 0x24, 0x58, 0, 0, 0, 0, 0x48, 0x8b, 0xd8,
];

pub(super) unsafe fn install() -> Result<()> {
    if crate::unchained::tools::hook_globals::cli_args().is_server()
        || std::env::var_os("UNCHAINED_MONO_SCROLLBACK").as_deref() != Some(std::ffi::OsStr::new("1"))
    {
        return Ok(());
    }
    let crc = crate::unchained::resolver_cache::executable_crc()?;
    ensure!(
        matches!(
            (current_platform(), crc),
            (PlatformType::STEAM, 0x04d195bc) | (PlatformType::EGS, 0xc5167625)
        ),
        "unsupported executable"
    );
    let base = *crate::unchained::startup::BASE_ADDR;
    let measure = (base + MEASURE) as *mut u8;
    let draw = (base + DRAW) as *mut u8;
    ensure!(
        std::slice::from_raw_parts(measure, 15) == MEASURE_BYTES && std::slice::from_raw_parts(draw, 31) == DRAW_BYTES,
        "scrollback code already modified"
    );
    // UEngine::InitializeObjectReferences' CreateFontObjectFromDefaultFont lambda.
    // Its unused closure receiver precedes the two by-value FNames and the point size.
    let create: unsafe extern "C" fn(*const u8, FName, FName, i32) -> *mut UObject =
        std::mem::transmute(base + 0x36c8e40usize);
    let get_large: unsafe extern "C" fn() -> *mut UObject = std::mem::transmute(base + 0x36d6150usize);
    let stock = get_large();
    ensure!(!stock.is_null(), "large font unavailable");
    let size = stock.byte_add(0x13c).cast::<i32>().read();
    ensure!((1..=128).contains(&size), "unexpected font size {size}");
    let mono = FName::with_type("Mono", EFindName::Add);
    let font = create(
        &0,
        FName::with_type("UnchainedConsoleScrollbackMono", EFindName::Add),
        mono,
        size,
    );
    ensure!(
        !font.is_null() && (*font).inherits_from("Font") && font.byte_add(0x140).cast::<FName>().read() == mono,
        "failed to create console Mono font"
    );
    // Check the live UE font cache rather than accepting the face name alone.
    let canvas_class = UObject::get_uobject_from_path("/Script/Engine.Canvas", false);
    ensure!(
        canvas_class.as_ref().is_some_and(|o| o.inherits_from("Class")),
        "Canvas unavailable"
    );
    let canvas = UClass::GetDefaultObject(canvas_class.cast(), false);
    let measure_text =
        UClass::find_function(canvas_class.cast(), "K2_TextSize").context("Canvas.K2_TextSize unavailable")?;
    #[repr(C)]
    struct TextSize {
        font: *mut UObject,
        text: FString,
        scale: [f32; 2],
        result: [f32; 2],
    }
    ensure!(
        !canvas.is_null()
            && (*measure_text).num_parms == 4
            && usize::from((*measure_text).parms_size) == size_of::<TextSize>()
            && usize::from((*measure_text).return_value_offset) == std::mem::offset_of!(TextSize, result),
        "unexpected Canvas measurement schema"
    );
    let widths = ["iiii", "WWWW", "    "].map(|text| {
        let mut args = TextSize {
            font,
            text: FString::from(text),
            scale: [1., 1.],
            result: [0.; 2],
        };
        canvas.ProcessEvent(measure_text.cast_mut(), (&raw mut args).cast());
        args.result[0]
    });
    ensure!(
        widths[0] > 0. && widths.iter().all(|w| w.is_finite() && (w - widths[0]).abs() <= 1.),
        "Mono face width mismatch: {widths:?}"
    );
    // Mirror UObjectBaseUtility::AddToRoot, for the lifetime of the process patch.
    let objects = &*GUObjectArray.read();
    ensure!(objects.is_live(font.cast()), "new font missing from object registry");
    let index = (*font).uobject_base_utility.uobject_base.internal_index;
    {
        let mut guard = objects.objects();
        let item = guard.item_mut(index);
        ensure!(item.object == font.cast(), "font registry slot changed");
        std::sync::atomic::AtomicI32::from_ptr(&raw mut item.flags)
            .fetch_or(1 << 30, std::sync::atomic::Ordering::SeqCst);
    }
    // DRAW: store the UFont in RBX, preserve both LEAs and zero the FString's
    // pointer/count/capacity using RSI (zero on both console-position paths).
    let mut d = [0x90u8; 31];
    d[..2].copy_from_slice(&[0x48, 0xbb]);
    d[2..10].copy_from_slice(&(font as u64).to_le_bytes());
    d[10..24].copy_from_slice(&DRAW_BYTES[5..19]);
    d[24..29].copy_from_slice(&[0x48, 0x89, 0x74, 0x24, 0x58]);
    // MEASURE: load R12 from DRAW's immutable font literal; preserve canvas load.
    let mut m = [0x90u8; 15];
    m[..3].copy_from_slice(&[0x4c, 0x8b, 0x25]);
    m[3..7].copy_from_slice(&((DRAW + 2 - MEASURE - 7) as i32).to_le_bytes());
    m[7..14].copy_from_slice(&MEASURE_BYTES[5..12]);
    let length = DRAW + d.len() - MEASURE;
    let mut old = PAGE_PROTECTION_FLAGS(0);
    VirtualProtect(measure.cast(), length, PAGE_EXECUTE_READWRITE, &mut old).context("scrollback write access")?;
    std::ptr::copy_nonoverlapping(d.as_ptr(), draw, d.len());
    std::ptr::copy_nonoverlapping(m.as_ptr(), measure, m.len());
    let mut unused = PAGE_PROTECTION_FLAGS(0);
    VirtualProtect(measure.cast(), length, old, &mut unused)?;
    FlushInstructionCache(GetCurrentProcess(), Some(measure.cast()), length)?;
    sinfo!("Console scrollback uses Mono at size {size}; measured iiii/WWWW/spaces {widths:?}");
    Ok(())
}
