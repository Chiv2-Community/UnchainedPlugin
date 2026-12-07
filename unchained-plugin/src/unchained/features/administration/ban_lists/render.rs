use super::model::{Ban, BanType};
use chrono::{DateTime, Utc};
use itertools::Itertools;
use std::{cmp::Reverse, net::IpAddr};
use tabled::{
    builder::Builder,
    settings::{Alignment, Padding, Style},
};

const ROW_LIMIT: usize = 200;

pub(crate) struct BanReport {
    rows: Vec<Ban>,
    total: usize,
}

pub(super) fn select<'a>(mut entries: impl Iterator<Item = &'a Ban>, query: Option<&str>) -> BanReport {
    let Some(query) = query else {
        let rows: Vec<_> = entries.by_ref().take(ROW_LIMIT).cloned().collect();
        let total = rows.len() + entries.count();
        return BanReport { rows, total };
    };
    if query.trim().is_empty() {
        return BanReport {
            rows: Vec::new(),
            total: 0,
        };
    }

    let ip = query.parse::<IpAddr>().ok().map(|ip| ip.to_canonical());
    let mut total = 0;
    let rows = entries
        .filter(|entry| {
            entry.playfab_id().eq_ignore_ascii_case(query)
                || ip.is_some_and(|ip| entry.offender.ip_address == Some(ip))
                || entry
                    .offender
                    .name
                    .as_deref()
                    .is_some_and(|name| name.eq_ignore_ascii_case(query))
        })
        .inspect(|_| total += 1)
        .enumerate()
        // Keep file order for equal timestamps.
        .k_smallest_by_key(ROW_LIMIT, |(i, ban)| (Reverse(ban.time_of_ban), *i))
        .map(|(_, ban)| ban.clone())
        .collect();
    BanReport { rows, total }
}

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
fn date(time: DateTime<Utc>) -> String {
    time.format("%-d %b, %Y").to_string()
}
fn ban_type(kind: BanType) -> &'static str {
    match kind {
        BanType::Account => "Account",
        BanType::Ip => "IP",
    }
}
fn table(rows: impl IntoIterator<Item = Vec<String>>) -> String {
    let mut table = Builder::from_iter(rows).build();
    table.with((Style::blank(), Alignment::left(), Padding::new(0, 1, 0, 0)));
    table.to_string()
}
pub fn summary(report: &BanReport, now: DateTime<Utc>) -> String {
    let header = [
        "Offender",
        "Type",
        "IP address",
        "Banned by",
        "Reason",
        "Ban date",
        "Duration",
        "Expiration",
        "Status",
    ]
    .map(str::to_owned)
    .to_vec();
    let rows = report.rows.iter().map(|ban| {
        let ip = ban.offender.ip_address.map(|ip| ip.to_string());
        vec![
            value(
                ban.offender
                    .name
                    .as_deref()
                    .or(ban.offender.playfab_id.as_deref())
                    .or(ip.as_deref()),
            ),
            ban_type(ban.ban_type).into(),
            value(ip.as_deref()),
            value(ban.banned_by.name.as_deref()),
            cell(
                &ban.reason
                    .as_deref()
                    .unwrap_or("-")
                    .chars()
                    .take(100)
                    .collect::<String>(),
            ),
            date(ban.time_of_ban),
            duration(ban),
            ban.effective_expiration()
                .map(date)
                .unwrap_or_else(|| "Permanent".into()),
            status(ban, now).into(),
        ]
    });
    format!(
        "Bans: {} (showing up to {ROW_LIMIT})\n{}",
        report.total,
        table(std::iter::once(header).chain(rows))
    )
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

pub fn history(report: &BanReport) -> String {
    if report.rows.is_empty() {
        return "No matching bans.".into();
    }
    let header = ["Banned by", "Reason", "Date", "Duration"].map(str::to_owned).to_vec();
    let rows = report.rows.iter().map(|ban| {
        vec![
            value(ban.banned_by.name.as_deref()),
            value(ban.reason.as_deref()),
            date(ban.time_of_ban),
            duration(ban),
        ]
    });
    let mut output = table(std::iter::once(header).chain(rows));
    if report.total > ROW_LIMIT {
        output.push_str(&format!("\nShowing {ROW_LIMIT} of {} matching bans.", report.total));
    }
    output
}

pub fn details(report: &BanReport, now: DateTime<Utc>) -> String {
    if report.rows.is_empty() {
        return "No matching bans.".into();
    }
    let mut output = format!("Matching bans: {} (showing up to {ROW_LIMIT})\n", report.total);
    for ban in &report.rows {
        let fields = [
            ("Ban type", ban_type(ban.ban_type).into()),
            ("Offender", value(ban.offender.name.as_deref())),
            ("Offender PlayFab ID", value(ban.offender.playfab_id.as_deref())),
            ("Offender network ID", value(ban.offender.network_id.as_deref())),
            (
                "Offender IP address",
                value(ban.offender.ip_address.map(|ip| ip.to_string()).as_deref()),
            ),
            ("Banned by", value(ban.banned_by.name.as_deref())),
            ("Admin PlayFab ID", value(ban.banned_by.playfab_id.as_deref())),
            ("Admin network ID", value(ban.banned_by.network_id.as_deref())),
            (
                "Admin IP address",
                value(ban.banned_by.ip_address.map(|ip| ip.to_string()).as_deref()),
            ),
            ("Reason", value(ban.reason.as_deref())),
            ("Ban date", date(ban.time_of_ban)),
            ("Duration", duration(ban)),
            (
                "Expiration",
                ban.expiration.map(date).unwrap_or_else(|| "Permanent".into()),
            ),
            (
                "Forced expiration",
                ban.forced_expiration
                    .as_ref()
                    .map(|forced| date(forced.date))
                    .unwrap_or_else(|| "-".into()),
            ),
            (
                "Expired by",
                value(
                    ban.forced_expiration
                        .as_ref()
                        .and_then(|forced| forced.expired_by.name.as_deref()),
                ),
            ),
            (
                "Unban reason",
                value(
                    ban.forced_expiration
                        .as_ref()
                        .and_then(|forced| forced.reason.as_deref()),
                ),
            ),
            (
                "Unbanning PlayFab ID",
                value(
                    ban.forced_expiration
                        .as_ref()
                        .and_then(|forced| forced.expired_by.playfab_id.as_deref()),
                ),
            ),
            (
                "Unbanning network ID",
                value(
                    ban.forced_expiration
                        .as_ref()
                        .and_then(|forced| forced.expired_by.network_id.as_deref()),
                ),
            ),
            (
                "Unbanning IP address",
                value(
                    ban.forced_expiration
                        .as_ref()
                        .and_then(|forced| forced.expired_by.ip_address)
                        .map(|ip| ip.to_string())
                        .as_deref(),
                ),
            ),
            ("Status", status(ban, now).into()),
        ];
        output.push_str(&table(fields.into_iter().map(|(key, value)| vec![key.into(), value])));
        output.push('\n');
    }
    output
}

fn status(ban: &Ban, now: DateTime<Utc>) -> &'static str {
    if ban.time_of_ban > now {
        "Scheduled"
    } else if ban.is_active(now) {
        "Active"
    } else {
        "Expired"
    }
}
