//! Open console scrollback renderer. The input line remains engine-owned.
use anyhow::{ensure, Result};
use std::ptr;
use unchained_sdk::Chivalry2::Engine::Runtime::Engine::Kismet::KismetSystemLibrary::UKismetSystemLibrary;
use unchained_sdk::Chivalry2::Engine::{
    EFindName, FIntPoint, FLinearColor, FName, FString, FVector2D, UCanvas, UConsole, UEngine,
    UFont,
};

#[unchained_macros_core::bind_func_detour(UConsole::PostRender_Console_Open)]
unsafe fn render_open(console_ptr: *mut UConsole, canvas_ptr: *mut UCanvas) {
    if canvas_ptr.is_null() || console_ptr.is_null() {
        return;
    }
    if crate::NATIVE_READY.get() != Some(&true) {
        return console_ptr.PostRender_Console_Open(canvas_ptr);
    }
    thread_local! { static FONT: std::cell::OnceCell<*mut UFont> = const { std::cell::OnceCell::new() }; }
    let font = FONT.with(|cache| {
        *cache.get_or_init(|| {
            create_font().unwrap_or_else(|error| {
                swarn!("Console font unavailable: {error}");
                ptr::null_mut()
            })
        })
    });
    let canvas = &*canvas_ptr;
    let Some(dpi) = canvas.dpi_scale().filter(|s| s.is_finite() && *s > 0.) else {
        return;
    };
    let (clip_x, clip_y) = (canvas.clip_x, canvas.clip_y);
    let console = &*console_ptr;
    if font.is_null() || console.settings.is_null() {
        return console_ptr.PostRender_Console_Open(canvas_ptr);
    }
    let settings = &*console.settings;
    let background_alpha = settings.background_opacity_percentage / 100.;
    let measure = |text: &FString| {
        let (mut x, mut y) = (0., 0.);
        canvas_ptr.StrLen(font, text, &mut x, &mut y, true);
        y / dpi
    };
    let line = measure(&FString::from("M"));
    if !line.is_finite() || line <= 0. {
        return console_ptr.PostRender_Console_Open(canvas_ptr);
    }
    let cvar = |name: &str| UKismetSystemLibrary::GetConsoleVariableIntValue(&FString::from(name));
    let (left, height) = if cvar("console.position.enable") != 0 {
        (
            cvar("console.position.x") as f32,
            clip_y - cvar("console.position.y") as f32,
        )
    } else {
        (0., (clip_y * 0.75).floor())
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
    canvas_ptr.K2_DrawTexture(
        ptr::null_mut(),
        FVector2D { x: left, y: 0. },
        FVector2D { x: clip_x, y },
        zero,
        one,
        FLinearColor {
            a: background_alpha,
            ..transparent
        },
        2,
        0.,
        zero,
    );
    let start = console.sb_head.saturating_sub(console.sb_pos);
    let lines = console.scrollback.as_slice();
    for text in lines.iter().take(start.saturating_add(1).max(0) as usize).rev() {
        if y <= -line {
            break;
        }
        y -= (measure(text) - line).max(0.);
        canvas_ptr.K2_DrawText(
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
    console_ptr.PostRender_InputLine(
        canvas_ptr,
        FIntPoint {
            x: left as i32,
            y: (height + 6.) as i32,
        },
    );
}

unsafe fn create_font() -> Result<*mut UFont> {
    let stock_ptr = UEngine::GetLargeFont();
    ensure!(!stock_ptr.is_null(), "large font unavailable");
    let stock = &*stock_ptr;
    let size = stock.LegacyFontSize;
    let mono = FName::with_type("Mono", EFindName::Add);
    let font_ptr = UEngine::InitializeObjectReferences_CreateFontObjectFromDefaultFont(
        &0,
        FName::with_type("UnchainedConsoleScrollbackMono", EFindName::Add),
        mono,
        size,
    );
    ensure!(!font_ptr.is_null(), "failed to create console Mono font");
    let font = &*font_ptr;
    ensure!(
        font.base.inherits_from("Font") && font.LegacyFontName == mono,
        "failed to create console Mono font"
    );
    font.base.uobject_base_utility.AddToRoot();

    Ok(font_ptr)
}
