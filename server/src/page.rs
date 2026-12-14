//! The status page at `/`: current releases, usage, and recent check-ins,
//! as one self-contained HTML document. Every value is escaped.

use std::fmt::Write;
use std::net::IpAddr;

use crate::checkins::Checkin;
use crate::manifest::Manifest;
use crate::stats::{DeviceRow, Report, StepRow};

/// The page's usage figures.
pub struct Usage {
    /// The figures cover the last `days` days.
    pub days: u64,
    pub devices: Vec<DeviceRow>,
    pub installer: Vec<StepRow>,
    /// The newest installer reports, newest first.
    pub reports: Vec<Report>,
}

const HEAD: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Raḥl OTA</title>
<style>
:root { color-scheme: light dark; --fg: #1d1d1f; --muted: #6e6e73; --line: #e2e2e6; --head: #f4f4f6; --bg: #ffffff; }
@media (prefers-color-scheme: dark) {
  :root { --fg: #ececf1; --muted: #9b9ba3; --line: #33333a; --head: #1f1f24; --bg: #141417; }
}
body { margin: 0 auto; max-width: 72rem; padding: 2rem 1rem 3rem; background: var(--bg); color: var(--fg);
  font: 15px/1.45 system-ui, -apple-system, "Segoe UI", Roboto, sans-serif; }
h1 { font-size: 1.5rem; margin: 0; }
h2 { font-size: 1.1rem; margin: 2.2rem 0 .6rem; }
a { color: inherit; }
.meta, .empty { color: var(--muted); }
.meta { margin: .3rem 0 0; }
.scroll { overflow-x: auto; }
table { border-collapse: collapse; width: 100%; }
th, td { text-align: left; padding: .45rem .7rem; border-bottom: 1px solid var(--line); vertical-align: top; }
th { background: var(--head); font-weight: 600; white-space: nowrap; }
td.num { text-align: right; white-space: nowrap; }
.mono { font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; font-size: .9em; }
.nowrap { white-space: nowrap; }
</style>
</head>
<body>
"#;

/// Renders the page. `generated` is the time shown in the header.
pub fn render(
    releases: &[Manifest],
    usage: &Usage,
    checkins: &[Checkin],
    generated: &str,
) -> String {
    let mut html = String::with_capacity(8 * 1024 + 256 * (releases.len() + checkins.len()));
    html.push_str(HEAD);
    let _ = writeln!(
        html,
        "<h1>Raḥl OTA</h1>\n<p class=\"meta\">Updated {} UTC · <a href=\"/v1/releases\">releases as JSON</a> · <a href=\"/flash\">install on an X4</a></p>",
        escape(&readable(generated))
    );

    html.push_str("<h2>Releases</h2>\n");
    if releases.is_empty() {
        html.push_str("<p class=\"empty\">Nothing published yet.</p>\n");
    } else {
        html.push_str(
            "<div class=\"scroll\"><table>\n<thead><tr><th>Device</th><th>Channel</th><th>Build</th>\
             <th>Version</th><th>Date</th><th>Commit</th><th>Size</th><th>Notes</th></tr></thead>\n<tbody>\n",
        );
        for m in releases {
            let _ = writeln!(
                html,
                "<tr><td>{}</td><td>{}</td><td class=\"mono\">{}</td><td>{}</td><td class=\"nowrap\">{}</td>\
                 <td class=\"mono\">{}</td><td class=\"num\" title=\"{} bytes\">{}</td><td>{}</td></tr>",
                escape(&m.device),
                escape(&m.channel),
                m.build,
                escape(&m.version),
                escape(or_dash(m.date.as_deref())),
                escape(or_dash(m.commit.as_deref())),
                m.size,
                human_size(m.size),
                escape(or_dash(m.notes.as_deref())),
            );
        }
        html.push_str("</tbody></table></div>\n");
    }

    render_usage(&mut html, usage);

    html.push_str("<h2>Recent check-ins</h2>\n");
    if checkins.is_empty() {
        html.push_str("<p class=\"empty\">No device has checked in yet.</p>\n");
    } else {
        html.push_str(
            "<div class=\"scroll\"><table>\n<thead><tr><th>Time (UTC)</th><th>Device</th><th>Channel</th>\
             <th>Build</th><th>Address</th><th>User agent</th></tr></thead>\n<tbody>\n",
        );
        for c in checkins {
            let build = c.build.map_or_else(|| "—".to_owned(), |b| b.to_string());
            let address = c.ip.as_deref().map_or_else(|| "—".to_owned(), mask_ip);
            let _ = writeln!(
                html,
                "<tr><td class=\"nowrap\">{}</td><td>{}</td><td>{}</td><td class=\"mono\">{}</td>\
                 <td class=\"mono\">{}</td><td>{}</td></tr>",
                escape(&readable(&c.t)),
                escape(&c.device),
                escape(&c.channel),
                escape(&build),
                escape(&address),
                escape(or_dash(c.ua.as_deref())),
            );
        }
        html.push_str("</tbody></table></div>\n");
    }
    html.push_str("</body>\n</html>\n");
    html
}

fn render_usage(html: &mut String, usage: &Usage) {
    let _ = writeln!(
        html,
        "<h2>Devices running Raḥl (last {} days)</h2>",
        usage.days
    );
    if usage.devices.is_empty() {
        html.push_str("<p class=\"empty\">No device has checked in.</p>\n");
    } else {
        html.push_str(
            "<p class=\"meta\">Counted by address: devices send no id. Build 0 is a development build.</p>\n\
             <div class=\"scroll\"><table>\n<thead><tr><th>Device</th><th>Addresses</th>\
             <th>On a release build</th><th>Newest build</th><th>Last seen (UTC)</th></tr></thead>\n<tbody>\n",
        );
        for d in &usage.devices {
            let newest = d
                .newest_build
                .map_or_else(|| "—".to_owned(), |b| b.to_string());
            let _ = writeln!(
                html,
                "<tr><td>{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td>\
                 <td class=\"mono\">{}</td><td class=\"nowrap\">{}</td></tr>",
                escape(&d.device),
                d.addresses,
                d.release,
                escape(&newest),
                escape(&readable(&d.last_seen)),
            );
        }
        html.push_str("</tbody></table></div>\n");
    }

    let _ = writeln!(html, "<h2>Web installer (last {} days)</h2>", usage.days);
    if usage.installer.iter().all(|s| s.ok + s.failed == 0) {
        html.push_str("<p class=\"empty\">No reports from the installer.</p>\n");
    } else {
        html.push_str(
            "<div class=\"scroll\"><table>\n<thead><tr><th>Step</th><th>Done</th><th>Failed</th>\
             <th>Addresses done</th></tr></thead>\n<tbody>\n",
        );
        for s in &usage.installer {
            let _ = writeln!(
                html,
                "<tr><td>{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td></tr>",
                escape(&s.step),
                s.ok,
                s.failed,
                s.ok_addresses,
            );
        }
        html.push_str("</tbody></table></div>\n");
    }
    if !usage.reports.is_empty() {
        html.push_str(
            "<h2>Recent installer reports</h2>\n<div class=\"scroll\"><table>\n<thead><tr><th>Time (UTC)</th>\
             <th>Step</th><th>Result</th><th>Device</th><th>Build</th><th>Address</th><th>Error</th></tr></thead>\n<tbody>\n",
        );
        for r in &usage.reports {
            let build = r.build.map_or_else(|| "—".to_owned(), |b| b.to_string());
            let address = r.ip.as_deref().map_or_else(|| "—".to_owned(), mask_ip);
            let _ = writeln!(
                html,
                "<tr><td class=\"nowrap\">{}</td><td>{}</td><td>{}</td><td>{}</td><td class=\"mono\">{}</td>\
                 <td class=\"mono\">{}</td><td>{}</td></tr>",
                escape(&readable(&r.t)),
                escape(&r.step),
                if r.ok { "done" } else { "failed" },
                escape(or_dash(r.device.as_deref())),
                escape(&build),
                escape(&address),
                escape(or_dash(r.error.as_deref())),
            );
        }
        html.push_str("</tbody></table></div>\n");
    }
}

/// Escapes text for element content and quoted attribute values.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// `2026-10-31T12:00:00Z` as `2026-10-31 12:00:00`, easier to read in a table.
fn readable(time: &str) -> String {
    time.strip_suffix('Z').unwrap_or(time).replacen('T', " ", 1)
}

fn or_dash(value: Option<&str>) -> &str {
    value.unwrap_or("—")
}

/// The page is public, so it shows only the network part of an address;
/// `checkins.jsonl` keeps the full one.
fn mask_ip(ip: &str) -> String {
    match ip.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => {
            let [a, b, c, _] = ip.octets();
            format!("{a}.{b}.{c}.x")
        }
        Ok(IpAddr::V6(ip)) => {
            let [a, b, c, ..] = ip.segments();
            format!("{a:x}:{b:x}:{c:x}::/48")
        }
        Err(_) => "?".to_owned(),
    }
}

fn human_size(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    let n = bytes as f64;
    if n < KIB {
        format!("{bytes} B")
    } else if n < KIB * KIB {
        format!("{:.1} KiB", n / KIB)
    } else {
        format!("{:.1} MiB", n / (KIB * KIB))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_markup() {
        assert_eq!(
            escape(r#"<a href="x">'&'</a>"#),
            "&lt;a href=&quot;x&quot;&gt;&#39;&amp;&#39;&lt;/a&gt;"
        );
        assert_eq!(escape("مِداد"), "مِداد");
    }

    #[test]
    fn masks_addresses() {
        assert_eq!(mask_ip("203.0.113.7"), "203.0.113.x");
        assert_eq!(mask_ip("2001:db8:abcd:12::1"), "2001:db8:abcd::/48");
        assert_eq!(mask_ip("<script>"), "?");
    }

    #[test]
    fn times() {
        assert_eq!(readable("2026-10-31T12:00:00Z"), "2026-10-31 12:00:00");
    }

    #[test]
    fn sizes() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(734_512), "717.3 KiB");
        assert_eq!(human_size(5 * 1024 * 1024), "5.0 MiB");
    }
}
