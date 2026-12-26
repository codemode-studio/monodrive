use chrono::{DateTime, Local};
use monodrive_core::places;

pub(crate) fn date(seconds: u64) -> String {
    i64::try_from(seconds)
        .ok()
        .filter(|s| *s > 0)
        .and_then(|s| DateTime::from_timestamp(s, 0))
        .map(|time| {
            time.with_timezone(&Local)
                .format(
                    if time.with_timezone(&Local).date_naive() == Local::now().date_naive() {
                        "Today at %H:%M"
                    } else {
                        "%-d %b %Y at %H:%M"
                    },
                )
                .to_string()
        })
        .unwrap_or_default()
}

pub(crate) fn store() -> Result<places::Store, String> {
    places::Store::user().ok_or_else(|| "Couldn’t locate the Monodrive support folder.".into())
}
