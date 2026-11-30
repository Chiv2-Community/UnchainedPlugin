//! Monospaced console scrollback and engine-owned input rendering.
use anyhow::{ensure, Result};
use std::cell::{Cell, OnceCell};
use std::ptr;
use unchained_sdk::Chivalry2::Engine::Runtime::Engine::Kismet::KismetSystemLibrary::UKismetSystemLibrary;
use unchained_sdk::Chivalry2::Engine::{
    EFindName, FIntPoint, FLinearColor, FName, FString, FVector2D, UCanvas, UConsole, UEngine,
    UFont, UObject,
};

/// Reimplements UConsole::PostRender_Console_Open to substitute the scrollback font
/// without complicated, build-specific byte-level rewrites.
#[unchained_macros_core::bind_func_detour(UConsole::PostRender_Console_Open)]
unsafe fn post_render_console_open_detour(console: *mut UConsole, canvas: *mut UCanvas) {
    if canvas.is_null() || console.is_null() {
        return;
    }
    if crate::NATIVE_READY.get() != Some(&true) {
        return console.PostRender_Console_Open(canvas);
    }
    let font = console_font();
    let Some(dpi) = (*canvas).dpi_scale().filter(|s| s.is_finite() && *s > 0.) else {
        return;
    };
    if font.is_null() || (*console).settings.is_null() {
        return console.PostRender_Console_Open(canvas);
    }
    let measure = |font: *mut UFont, text: &FString| {
        let (mut x, mut y) = (0., 0.);
        canvas.StrLen(font, text, &mut x, &mut y, true);
        y / dpi
    };
    let line = measure(font, &FString::from("M"));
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
    // PostRender_InputLine draws its background upward from height, not below it.
    let input_height = measure(font, &FString::from("> "));
    let scrollback_bottom = height - input_height;
    let mut y = scrollback_bottom - line;
    canvas.K2_DrawTexture(
        ptr::null_mut(),
        FVector2D { x: left, y: 0. },
        FVector2D { x: (*canvas).clip_x, y: scrollback_bottom },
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
        y -= (measure(font, text) - line).max(0.);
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
    draw_input(
        console,
        canvas,
        FIntPoint {
            x: left as i32,
            y: (height + 6.) as i32,
        },
        font,
    );
}

#[unchained_macros_core::bind_func_detour(UConsole::PostRender_InputLine)]
unsafe fn post_render_input_line_detour(console: *mut UConsole, canvas: *mut UCanvas, position: FIntPoint) {
    let font = if crate::NATIVE_READY.get() == Some(&true) {
        console_font()
    } else {
        ptr::null_mut()
    };
    draw_input(console, canvas, position, font);
}

#[unchained_macros_core::bind_func_detour(UEngine::GetSmallFont)]
unsafe fn get_small_font_detour() -> *mut UFont {
    let font = CONSOLE_INPUT_FONT.get();
    if font.is_null() { UEngine::GetSmallFont() } else { font }
}

#[unchained_macros_core::bind_func_detour(UEngine::GetLargeFont)]
unsafe fn get_large_font_detour() -> *mut UFont {
    let font = CONSOLE_INPUT_FONT.get();
    if font.is_null() { UEngine::GetLargeFont() } else { font }
}

unsafe fn draw_input(console: *mut UConsole, canvas: *mut UCanvas, position: FIntPoint, font: *mut UFont) {
    struct Restore(*mut UFont);
    impl Drop for Restore {
        fn drop(&mut self) {
            CONSOLE_INPUT_FONT.set(self.0);
        }
    }
    let _restore = Restore(CONSOLE_INPUT_FONT.replace(font));
    console.PostRender_InputLine(canvas, position);
}

unsafe fn console_font() -> *mut UFont {
    CONSOLE_FONT.with(|cache| *cache.get_or_init(|| create_console_font().unwrap_or_else(|error| {
        swarn!("Console font unavailable: {error}");
        ptr::null_mut()
    })))
}

thread_local! {
    static CONSOLE_FONT: OnceCell<*mut UFont> = const { OnceCell::new() };
    static CONSOLE_INPUT_FONT: Cell<*mut UFont> = const { Cell::new(ptr::null_mut()) };
}

unsafe fn create_console_font() -> Result<*mut UFont> {
    let stock = UEngine::GetLargeFont();
    ensure!(!stock.is_null(), "large font unavailable");
    let size = (*stock).LegacyFontSize;
    let mono = FName::with_type("Mono", EFindName::Add);
    let font = UEngine::InitializeObjectReferences_CreateFontObjectFromDefaultFont(
        &0,
        FName::with_type("UnchainedConsoleScrollbackMono", EFindName::Add),
        mono,
        size,
    );
    ensure!(
        !font.is_null()
            && (*font.cast::<UObject>()).inherits_from("Font")
            && (*font).LegacyFontName == mono,
        "failed to create console Mono font"
    );
    (*font).base.uobject_base_utility.AddToRoot();

    Ok(font.cast())
}
