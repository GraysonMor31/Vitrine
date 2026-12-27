//! Text for the island. No Windows calls.

const DAYS: [&str; 7] =
    ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September",
    "October", "November", "December",
];

pub fn time(hour: u16, minute: u16, twenty_four: bool) -> String {
    if twenty_four {
        return format!("{hour:02}:{minute:02}");
    }
    let suffix = if hour < 12 { "AM" } else { "PM" };
    let hour = match hour % 12 {
        0 => 12,
        h => h,
    };
    format!("{hour}:{minute:02} {suffix}")
}

/// `weekday` counts from Sunday = 0 and `month` from January = 1, as Windows does.
pub fn date(weekday: u16, month: u16, day: u16) -> String {
    let weekday = DAYS.get(weekday as usize).copied().unwrap_or("");
    let month = (month as usize)
        .checked_sub(1)
        .and_then(|i| MONTHS.get(i))
        .copied()
        .unwrap_or("");
    format!("{weekday}, {month} {day}")
}

/// Like [`date`], abbreviated to fit the taskbar.
pub fn short_date(weekday: u16, month: u16, day: u16) -> String {
    let weekday = DAYS.get(weekday as usize).map_or("", |name| &name[..3]);
    let month = (month as usize)
        .checked_sub(1)
        .and_then(|i| MONTHS.get(i))
        .map_or("", |name| &name[..3]);
    format!("{weekday} {month} {day}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_both_clock_styles() {
        assert_eq!(time(0, 5, false), "12:05 AM");
        assert_eq!(time(13, 30, false), "1:30 PM");
        assert_eq!(time(9, 7, true), "09:07");
    }

    #[test]
    fn formats_dates_and_survives_bad_input() {
        assert_eq!(date(6, 12, 26), "Saturday, December 26");
        assert_eq!(short_date(0, 12, 27), "Sun Dec 27");
        assert_eq!(date(9, 0, 1), ",  1");
    }
}
