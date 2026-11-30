//! Client-only PoC for the two verified 2.11.4 scrollback sites. Game thread at engine init return.
use anyhow::{ensure, Context, Result};
use unchained_sdk::{
    current_platform,
    Chivalry2::Engine::{EFindName, FName, FString, GUObjectArray, UClass, UObject},
    PlatformType,
};
mod sites;

pub(super) unsafe fn install() -> Result<()> {
    if crate::unchained::tools::hook_globals::cli_args().is_server()
        || std::env::var_os("UNCHAINED_MONO_SCROLLBACK").as_deref() != Some(std::ffi::OsStr::new("1"))
    {
        return Ok(());
    }
    ensure!(
        matches!(current_platform(), PlatformType::STEAM | PlatformType::EGS),
        "unsupported platform"
    );
    let sites = sites::Sites::resolve()?;
    // UEngine::InitializeObjectReferences' CreateFontObjectFromDefaultFont lambda.
    // Its unused closure receiver precedes the two by-value FNames and the point size.
    let create: unsafe extern "C" fn(*const u8, FName, FName, i32) -> *mut UObject = std::mem::transmute(sites.create);
    let get_large: unsafe extern "C" fn() -> *mut UObject = std::mem::transmute(sites.get_large);
    let stock = get_large();
    ensure!(!stock.is_null(), "large font unavailable");
    let class = (*stock).uobject_base_utility.uobject_base.class_private;
    let size_prop = UClass::find_property(class, "LegacyFontSize").context("font size property missing")?;
    let name_prop = UClass::find_property(class, "LegacyFontName").context("font face property missing")?;
    ensure!(
        size_prop.type_name == "IntProperty" && name_prop.type_name == "NameProperty",
        "unexpected font properties"
    );
    let size = stock.byte_add(size_prop.offset).cast::<i32>().read();
    ensure!((1..=128).contains(&size), "unexpected font size {size}");
    let mono = FName::with_type("Mono", EFindName::Add);
    let font = create(
        &0,
        FName::with_type("UnchainedConsoleScrollbackMono", EFindName::Add),
        mono,
        size,
    );
    ensure!(
        !font.is_null()
            && (*font).inherits_from("Font")
            && font.byte_add(name_prop.offset).cast::<FName>().read() == mono,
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
    sites.apply(font as usize)?;
    sinfo!("Console scrollback uses Mono at size {size}; measured iiii/WWWW/spaces {widths:?}");
    Ok(())
}
