use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_BYTES: u64 = 1024;

#[derive(serde::Serialize, serde::Deserialize)]
struct LastCheck {
    checked_at: u64,
}

pub(crate) fn record() {
    let Some(home) = paneflow_home::paneflow_home() else {
        return;
    };
    if let Err(error) = record_in(&home, SystemTime::now()) {
        log::warn!("update check: its time could not be saved: {error}");
    }
}

fn record_in(home: &Path, at: SystemTime) -> std::io::Result<()> {
    let checked_at = at
        .duration_since(UNIX_EPOCH)
        .map_err(std::io::Error::other)?
        .as_secs();
    let contents = serde_json::to_vec(&LastCheck { checked_at })?;
    paneflow_home::write_atomically(&paneflow_home::last_update_check_path_in(home), &contents)
}

pub(crate) fn read_in(home: &Path) -> Option<SystemTime> {
    let path = paneflow_home::last_update_check_path_in(home);
    let last: LastCheck = paneflow_host::bootstrap::read_json_record(&path, MAX_BYTES)?;
    UNIX_EPOCH.checked_add(Duration::from_secs(last.checked_at))
}

pub(crate) fn label(checked: Option<SystemTime>, now: SystemTime) -> String {
    let Some(checked) = checked else {
        return "Last Checked: Never".to_string();
    };
    let seconds = now.duration_since(checked).unwrap_or_default().as_secs();
    let (count, unit) = match seconds {
        0..60 => return "Last Checked: Just Now".to_string(),
        60..3_600 => (seconds / 60, "Minute"),
        3_600..86_400 => (seconds / 3_600, "Hour"),
        _ => (seconds / 86_400, "Day"),
    };
    let plural = if count == 1 { "" } else { "s" };
    format!("Last Checked: {count} {unit}{plural} Ago")
}

const AGE_UNITS: [(u64, &str); 6] = [
    (31_536_000, "year"),
    (2_592_000, "month"),
    (604_800, "week"),
    (86_400, "day"),
    (3_600, "hour"),
    (60, "minute"),
];

pub(crate) fn tooltip(checked: SystemTime, now: SystemTime) -> String {
    let seconds = now.duration_since(checked).unwrap_or_default().as_secs();
    let Some((span, unit)) = AGE_UNITS.into_iter().find(|(span, _)| seconds >= *span) else {
        return "Last Checked: now".to_string();
    };
    let count = seconds / span;
    let plural = if count == 1 { "" } else { "s" };
    format!("Last Checked: {count} {unit}{plural} ago")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_check_reads_back_and_ages_in_the_label() {
        let home = tempfile::tempdir().unwrap();
        let checked = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        assert_eq!(read_in(home.path()), None);
        assert_eq!(label(None, checked), "Last Checked: Never");
        record_in(home.path(), checked).unwrap();
        let read = read_in(home.path());
        assert_eq!(read, Some(checked));
        for (later, shown) in [
            (0, "Just Now"),
            (59, "Just Now"),
            (60, "1 Minute Ago"),
            (7_199, "1 Hour Ago"),
            (7_200, "2 Hours Ago"),
            (86_400 * 3, "3 Days Ago"),
        ] {
            assert_eq!(
                label(read, checked + Duration::from_secs(later)),
                format!("Last Checked: {shown}")
            );
        }
        assert_eq!(
            label(read, checked - Duration::from_secs(30)),
            "Last Checked: Just Now"
        );
    }

    #[test]
    fn the_about_tooltip_ages_in_the_largest_whole_unit() {
        let checked = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        for (later, shown) in [
            (0, "now"),
            (59, "now"),
            (60, "1 minute ago"),
            (7_200, "2 hours ago"),
            (86_400, "1 day ago"),
            (604_800 * 2, "2 weeks ago"),
            (2_592_000, "1 month ago"),
            (31_536_000 * 3, "3 years ago"),
        ] {
            assert_eq!(
                tooltip(checked, checked + Duration::from_secs(later)),
                format!("Last Checked: {shown}")
            );
        }
    }
}
