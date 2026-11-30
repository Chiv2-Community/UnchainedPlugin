//! Open console scrollback renderer. The input line remains engine-owned.
use anyhow::{ensure, Context, Result};
use std::ptr;
use unchained_sdk::Chivalry2::Engine::Runtime::Engine::Kismet::KismetSystemLibrary::UKismetSystemLibrary;
use unchained_sdk::Chivalry2::Engine::{
    EFindName, FIntPoint, FLinearColor, FName, FString, FVector2D, GUObjectArray, UCanvas, UClass, UConsole, UEngine,
    UFont, UObject,
};

#[unchained_macros_core::bind_func_detour(UConsole::PostRender_Console_Open)]
unsafe fn render_open(console: *mut UConsole, canvas: *mut UCanvas) {
    if canvas.is_null() || console.is_null() {
        return;
    }
    if crate::NATIVE_READY.get() != Some(&true) {
        return console.PostRender_Console_Open(canvas);
    }
    thread_local! { static FONT: std::cell::OnceCell<*mut UFont> = const { std::cell::OnceCell::new() }; }
    let font = FONT.with(|cache| {
        *cache.get_or_init(|| {
            create_font(canvas).unwrap_or_else(|error| {
                swarn!("Console font unavailable: {error}");
                ptr::null_mut()
            })
        })
    });
    let Some(dpi) = (*canvas).dpi_scale().filter(|s| s.is_finite() && *s > 0.) else {
        return;
    };
    if font.is_null() || (*console).settings.is_null() {
        return console.PostRender_Console_Open(canvas);
    }
    let measure = |text: &FString| {
        let (mut x, mut y) = (0., 0.);
        canvas.StrLen(font, text, &mut x, &mut y, true);
        y / dpi
    };
    let line = measure(&FString::from("M"));
    if !line.is_finite() || line <= 0. {
        return console.PostRender_Console_Open(canvas);
    }
    let cvar = |name: &str| UKismetSystemLibrary::GetConsoleVariableIntValue(&FString::from(name));
    let (left, height) = if cvar("console.position.enable") != 0 {
        (
            cvar("console.position.x") as f32,
            (*canvas).clip_y - cvar("console.position.y") as f32,
        )
    } else {
        (0., ((*canvas).clip_y * 0.75).floor())
    };
    let zero = FVector2D::default();
    let one = FVector2D { x: 1., y: 1. };
    let transparent = FLinearColor::default();
    let white = FLinearColor {
        r: 1.,
        g: 1.,
        b: 1.,
        a: 1.,
    };
    let mut y = height - line;
    canvas.K2_DrawTexture(
        ptr::null_mut(),
        FVector2D { x: left, y: 0. },
        FVector2D { x: (*canvas).clip_x, y },
        zero,
        one,
        FLinearColor {
            a: (*(*console).settings).background_opacity_percentage / 100.,
            ..transparent
        },
        2,
        0.,
        zero,
    );
    let start = (*console).sb_head.saturating_sub((*console).sb_pos);
    let lines = (*console).scrollback.as_slice();
    for text in lines.iter().take(start.saturating_add(1).max(0) as usize).rev() {
        if y <= -line {
            break;
        }
        y -= (measure(text) - line).max(0.);
        canvas.K2_DrawText(
            font,
            text,
            FVector2D { x: left, y },
            one,
            white,
            0.,
            transparent,
            zero,
            false,
            false,
            false,
            transparent,
        );
        y -= line;
    }
    console.PostRender_InputLine(
        canvas,
        FIntPoint {
            x: left as i32,
            y: (height + 6.) as i32,
        },
    );
}

unsafe fn create_font(canvas: *mut UCanvas) -> Result<*mut UFont> {
    let stock = UEngine::GetLargeFont().cast::<UObject>();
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
    let widths = ["iiii", "WWWW", "    "].map(|text| {
        let mut output = FVector2D::default();
        UCanvas::K2_TextSize(
            canvas,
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
    // Mirror UObjectBaseUtility::AddToRoot, for the lifetime of the renderer.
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
    Ok(font.cast())
}
