//! Client-only PoC for the two verified 2.11.4 scrollback sites. Game thread at engine init return.
use anyhow::{ensure, Context, Result};
use unchained_sdk::{
    current_platform,
    Chivalry2::Engine::{EFindName, FName, FString, GUObjectArray, UClass, UObject},
    PlatformType,
};
mod sites;

use sites::ConsoleScrollback;
use unchained_macros_core::{register_patch, CheckedEdit, Patch};
use unchained_sdk::Chivalry2::Engine::{FVector2D, UCanvas};

#[register_patch(ConsoleScrollback, || {
    let args = crate::unchained::tools::hook_globals::cli_args();
    !args.is_server() && !args.is_headless && !args.disable_mono_scrollback && matches!(current_platform(), PlatformType::STEAM | PlatformType::EGS)
})]
static MONO_SCROLLBACK: Patch = unsafe { Patch::after_engine_init(|base| prepare(base).map_err(|e| e.to_string())) };

unsafe fn prepare(base: u64) -> Result<Vec<CheckedEdit>> {
    let sites = sites::Sites::locate(base)?;
    let stock = unchained_sdk::Chivalry2::Engine::UEngine::GetLargeFont().cast::<UObject>();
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
    let font = unchained_sdk::Chivalry2::Engine::Runtime::Engine::Engine::Engine::create_default_font(
        &0,
        FName::with_type("UnchainedConsoleScrollbackMono", EFindName::Add),
        mono,
        size,
    )
    .cast::<UObject>();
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
    ensure!(!canvas.is_null(), "Canvas CDO unavailable");
    let widths = ["iiii", "WWWW", "    "].map(|text| {
        let mut output = FVector2D::default();
        UCanvas::K2_TextSize(
            canvas.cast(),
            &mut output,
            font.cast(),
            &FString::from(text),
            FVector2D { x: 1., y: 1. },
        );
        output.x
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

    sinfo!("Validated Mono scrollback font at size {size}; measured iiii/WWWW/spaces {widths:?}");
    sites.edits(font as usize)
}
