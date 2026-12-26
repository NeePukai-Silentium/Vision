//! What went wrong inside an app: every panic is written to `%LOCALAPPDATA%\Silentium\<App>\errors.log` with the place
//! in the code, so a failure on someone's computer can be found. The file stays on that computer.

use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

/// The file starts over when it grows past this.
const LIMIT: u64 = 256 * 1024;

pub fn keep(app: &str, version: &str) {
    let Some(folder) = std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("Silentium").join(app)) else { return };
    let version = version.to_string();
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let path = folder.join("errors.log");
        let _ = std::fs::create_dir_all(&folder);
        let full = std::fs::metadata(&path).is_ok_and(|meta| meta.len() > LIMIT);
        let file = std::fs::OpenOptions::new().create(true).write(true).append(!full).truncate(full).open(&path);
        if let Ok(mut file) = file {
            let _ = writeln!(file, "{} · {version}\n{info}\n", now());
        }
        usual(info);
    }));
}

/// `2026-12-22 11:30:05 UTC`.
fn now() -> String {
    let seconds = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs());
    let (year, month, day) = date((seconds / 86_400) as i64);
    let rest = seconds % 86_400;
    format!("{year}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC", rest / 3600, rest / 60 % 60, rest % 60)
}

/// A day counted from 1970-01-01 in the calendar.
fn date(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let of_era = days.rem_euclid(146_097);
    let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * of_year + 2) / 153;
    let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
    (year_of_era + era * 400 + i64::from(month <= 2), month, of_year - (153 * shifted + 2) / 5 + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_become_dates() {
        assert_eq!(date(0), (1970, 1, 1));
        assert_eq!(date(11_016), (2000, 2, 29));
        assert_eq!(date(20_809), (2026, 12, 22));
    }
}
