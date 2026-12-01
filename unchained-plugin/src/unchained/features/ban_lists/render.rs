use super::files::Entry;
use super::model::{Ban, BanType};
use chrono::{DateTime, Datelike, Months, Utc};
use tabled::{
    builder::Builder,
    settings::{Alignment, Padding, Style},
};

fn cell(text: &str) -> String {
    text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}
fn value(text: Option<&str>) -> String {
    text.filter(|s| !s.is_empty()).map(cell).unwrap_or_else(|| "-".into())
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
    let mut builder = Builder::default();
    for row in rows {
        builder.push_record(row);
    }
    let mut table = builder.build();
    table.with((Style::blank(), Alignment::left(), Padding::new(0, 1, 0, 0)));
    table.to_string()
}
pub fn summary(entries: &[Entry], now: DateTime<Utc>) -> String {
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
    let rows = entries.iter().take(200).map(|entry| {
        let ban = &entry.ban;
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
            if ban.is_active(now) { "Active" } else { "Expired" }.into(),
        ]
    });
    format!(
        "Bans: {} (showing up to 200)\n{}",
        entries.len(),
        table(std::iter::once(header).chain(rows))
    )
}
fn matching<'a>(entries: &'a [Entry], query: &str) -> Vec<&'a Entry> {
    if query.trim().is_empty() {
        return Vec::new();
    }
    let ip = query.parse::<std::net::IpAddr>().ok().map(|ip| ip.to_canonical());
    let mut matches: Vec<_> = entries
        .iter()
        .filter(|entry| {
            entry.ban.playfab_id().eq_ignore_ascii_case(query)
                || ip.is_some_and(|ip| entry.ban.offender.ip_address == Some(ip))
                || entry
                    .ban
                    .offender
                    .name
                    .as_deref()
                    .is_some_and(|name| name.eq_ignore_ascii_case(query))
        })
        .collect();
    matches.sort_by(|a, b| {
        b.ban
            .time_of_ban
            .cmp(&a.ban.time_of_ban)
            .then_with(|| a.file.cmp(&b.file))
    });
    matches
}

fn duration(ban: &Ban) -> String {
    let end = match ban.expiration {
        Some(end) => end,
        None => match ban.ban_duration.as_deref() {
            None => return "Permanent".into(),
            Some(text) => {
                let end = humantime::parse_duration(text)
                    .ok()
                    .and_then(|duration| chrono::TimeDelta::from_std(duration).ok())
                    .and_then(|duration| ban.time_of_ban.checked_add_signed(duration));
                let Some(end) = end else {
                    return "-".into();
                };
                end
            }
        },
    };
    let start = ban.time_of_ban;
    if end < start {
        return "-".into();
    }
    // Count whole calendar months first so month lengths and leap years stay accurate.
    let mut months = ((end.year() - start.year()) * 12 + end.month() as i32 - start.month() as i32) as u32;
    let mut anchor = start.checked_add_months(Months::new(months));
    if anchor.is_none_or(|anchor| anchor > end) {
        months = months.saturating_sub(1);
        anchor = start.checked_add_months(Months::new(months));
    }
    let Some(anchor) = anchor else {
        return "-".into();
    };
    let remaining = end - anchor;
    let units = [
        (i64::from(months / 12), "Year"),
        (i64::from(months % 12), "Month"),
        (remaining.num_days(), "Day"),
        (remaining.num_hours() % 24, "Hour"),
        (remaining.num_minutes() % 60, "Minute"),
        (remaining.num_seconds() % 60, "Second"),
    ];
    let parts: Vec<_> = units
        .into_iter()
        .filter(|(count, _)| *count != 0)
        .map(|(count, unit)| format!("{count} {unit}{}", if count == 1 { "" } else { "s" }))
        .collect();
    if parts.is_empty() {
        if end == start {
            "0 Seconds".into()
        } else {
            "Less than 1 Second".into()
        }
    } else {
        parts.join(", ")
    }
}

pub fn history(entries: &[Entry], query: &str) -> String {
    let matches = matching(entries, query);
    if matches.is_empty() {
        return "No matching bans.".into();
    }
    let header = ["Banned by", "Reason", "Date", "Duration"].map(str::to_owned).to_vec();
    let rows = matches.iter().take(200).map(|entry| {
        let ban = &entry.ban;
        vec![
            value(ban.banned_by.name.as_deref()),
            value(ban.reason.as_deref()),
            date(ban.time_of_ban),
            duration(ban),
        ]
    });
    let mut output = table(std::iter::once(header).chain(rows));
    if matches.len() > 200 {
        output.push_str(&format!("\nShowing 200 of {} matching bans.", matches.len()));
    }
    output
}

pub fn details(entries: &[Entry], query: &str, now: DateTime<Utc>) -> String {
    let matches = matching(entries, query);
    if matches.is_empty() {
        return "No matching bans.".into();
    }
    let mut output = format!("Matching bans: {} (showing up to 200)\n", matches.len());
    for entry in matches.into_iter().take(200) {
        let ban = &entry.ban;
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
            ("Status", if ban.is_active(now) { "Active" } else { "Expired" }.into()),
            ("File", cell(&entry.file)),
        ];
        output.push_str(&table(fields.into_iter().map(|(key, value)| vec![key.into(), value])));
        output.push('\n');
    }
    output
}
