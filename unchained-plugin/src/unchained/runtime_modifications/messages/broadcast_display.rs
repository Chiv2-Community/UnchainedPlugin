//! Localized broadcast presentation.

use unchained_sdk::Chivalry2::Engine::{
    APlayerController, FLinearColor, FName, FString, FText, InvariantText, UObject, UObjectType, UPlayer, UWorld,
};
use unchained_sdk::Chivalry2::TBL::{ATBLPlayerController, EChatType::EChatType, UTBLGameInstance};
use crate::unchained::events::broadcast_message::game_chat::broadcast_parts;

#[unchained_macros_core::bind_func_detour(ATBLPlayerController::ClientReceiveLocalizedChat_Implementation)]
pub(crate) unsafe fn client_receive_localized_chat_detour(
    this: *mut ATBLPlayerController,
    message: *const FText,
    channel: u32,
) {
    let displayed = broadcast_channel(channel).and_then(|channel| {
        let raw = unsafe { FText::from_ptr(message)?.ToString() }.copy_to_string().ok()?;
        display_broadcast(this.cast(), channel, &raw)
    });
    if displayed.is_none() {
        unsafe { this.ClientReceiveLocalizedChat_Implementation(message, channel); }
    }
}

fn broadcast_channel(channel: u32) -> Option<EChatType> {
    EChatType::from_repr(channel as usize)
        .filter(|channel| matches!(channel, EChatType::AllSay | EChatType::ServerSay))
}

fn display_parts(message: &str) -> Option<(&str, &str, bool, FLinearColor)> {
    let (title, body, color) = broadcast_parts(message)?;
    // Presentation only: this hook receives localized system chat, not player commands.
    let is_sender_dev = title == "Server Console";
    let rgb = if is_sender_dev {
        0x00FFFF
    } else {
        color.unwrap_or(0xFFFFFF)
    };
    let rgb = [16, 8, 0].map(|shift| ((rgb >> shift) & 0xFF) as u8);
    Some((title, body, is_sender_dev, FLinearColor::from_srgb8(rgb, 1.0)))
}

fn display_broadcast(controller_ptr: *mut APlayerController, channel: EChatType, raw: &str) -> Option<()> {
    let (title, body, is_sender_dev, origin_color) = display_parts(raw)?;
    // Match ClientReceiveLocalizedChat's Player guard and virtual GetWorld call.
    let controller = unsafe { APlayerController::from_ptr(controller_ptr) }?;
    unsafe { UPlayer::from_ptr(controller.player) }?;
    let world = unsafe { UWorld::from_ptr(controller.base.GetWorld()) }?;
    let instance = world.owning_game_instance;
    if !unsafe { UObject::from_ptr(instance.cast())?.inherits_from("TBLGameInstance") } {
        return None;
    }
    // Keep the native console line, but log the already-decoded envelope once.
    super::chat::record_system_message(channel, title, body);
    let channel = channel as u32;
    let mut console_line = FString::from(format!("<{channel}>: {raw}").as_str());
    let title = InvariantText::new(title);
    let body = InvariantText::new(body);
    unsafe {
        controller_ptr.ClientMessage(&mut console_line, FName::default(), 0.0);
        instance.cast::<UTBLGameInstance>().AddChatLine(
            title.as_ptr(),
            body.as_ptr(),
            channel,
            false,
            is_sender_dev,
            &origin_color,
        );
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_override_accepts_only_global_channels() {
        for channel in EChatType::ALL {
            let expected = matches!(channel, EChatType::AllSay | EChatType::ServerSay).then_some(channel);
            assert_eq!(broadcast_channel(channel as u32), expected);
        }
        assert!(broadcast_channel(u32::MAX).is_none());
        let (title, body, dev, color) = display_parts("{$Map Change}\nStarting match on Wardenglade.").unwrap();
        assert_eq!((title, body, dev), ("Map Change", "Starting match on Wardenglade.", false));
        assert_eq!([color.r, color.g, color.b, color.a], [1.0; 4]);
    }

    #[test]
    fn null_controller_skips_native_display() {
        assert!(display_broadcast(
            std::ptr::null_mut(),
            EChatType::AllSay,
            "{$Title}\nHello"
        )
        .is_none());
    }

    #[test]
    fn ordinary_chat_does_not_enable_server_console_presentation() {
        assert!(display_parts("Server Console: Hello").is_none());
    }

    #[test_case::test_case(EChatType::AllSay, "{$Server Console}\nHello"; "global")]
    #[test_case::test_case(EChatType::ServerSay, "{$Server Console}\nHello"; "server")]
    #[test_case::test_case(EChatType::AllSay, "{$Server Console|#FF0000}\nHello"; "conflicting_color")]
    fn server_console_presentation_is_always_developer_cyan(channel: EChatType, message: &str) {
        assert_eq!(broadcast_channel(channel as u32), Some(channel));
        let (title, body, dev, color) = display_parts(message).unwrap();
        assert_eq!((title, body, dev), ("Server Console", "Hello", true));
        assert_eq!([color.r, color.g, color.b, color.a], [0.0, 1.0, 1.0, 1.0]);
    }

    #[test]
    fn black_broadcast_color_is_not_replaced_by_default_white() {
        let (_, _, _, color) =
            display_parts("{$Title|#000000}\nHello").unwrap();
        assert_eq!([color.r, color.g, color.b, color.a], [0.0, 0.0, 0.0, 1.0]);
    }

    #[test]
    fn broadcast_rgb_becomes_linear_origin_color_with_opaque_alpha() {
        let (_, body, is_sender_dev, color) =
            display_parts("{$Announcement|#FF8000}\nHello").unwrap();
        assert_eq!(body, "Hello");
        assert!(!is_sender_dev);
        assert_eq!([color.r, color.b, color.a], [1.0, 0.0, 1.0]);
        assert!((color.g - 0.2158605).abs() < 0.000001);
    }
}
