use super::model::Ban;

pub(super) fn ban_added(ban: &Ban) -> String {
    let offender = &ban.offender;
    let ip = offender.ip_address.map(|ip| ip.to_string());
    let name = value(offender.name.as_deref().or(ip.as_deref()));
    let id = value(offender.playfab_id.as_deref());
    let admin = &ban.banned_by;
    let actor = if admin.name.as_deref() == Some("Server Console") && admin.playfab_id.is_none() {
        "Server Console".into()
    } else {
        format!(
            "{} ({})",
            value(admin.name.as_deref()),
            value(admin.playfab_id.as_deref())
        )
    };
    let mut message = format!("User {name} ({id}) banned for {} by {actor}", duration(ban));
    if let Some(reason) = ban.reason.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        message.push_str(": ");
        message.push_str(&cell(reason));
    }
    if !message.ends_with('.') {
        message.push('.');
    }
    message
}

pub(super) fn denial_message(reason: Option<&str>) -> String {
    const BANNED: &str = "You are banned from this server.";
    let reason = cell(reason.unwrap_or_default());
    match reason.trim() {
        "" => BANNED.into(),
        reason => format!("{BANNED} Reason: {reason}"),
    }
}

fn duration(ban: &Ban) -> String {
    match ban.expiration {
        None => "Permanent".into(),
        Some(end) => (end - ban.time_of_ban)
            .to_std()
            .map(humantime::format_duration)
            .map(|duration| duration.to_string())
            .unwrap_or_else(|_| "-".into()),
    }
}

fn cell(text: &str) -> String {
    text.replace(char::is_control, " ")
}
fn value(text: Option<&str>) -> String {
    text.filter(|s| !s.is_empty()).map(cell).unwrap_or_else(|| "-".into())
}
