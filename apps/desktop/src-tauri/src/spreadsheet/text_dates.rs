//! Dates in CSV and TSV files.
//!
//! These files hold only text, so a date column used to stay text and every
//! date formula over it returned 0. A column becomes real dates only when the
//! whole column says the same thing: each filled cell under its heading is a
//! clear date. Nothing is guessed. A column of codes, or one that mixes dates
//! with other text, stays text, and so does a column such as 03/04/2026 where
//! no row shows whether the day or the month comes first. The import reports
//! that last kind, so the reader is told instead of finding a wrong month.

use std::collections::BTreeMap;

/// Text rows allowed above the first date in a column: a heading, or the few
/// title lines that bank and broker exports put first.
const MAX_HEADING_CELLS: usize = 10;

const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Order {
    MonthFirst,
    DayFirst,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Part {
    number: u32,
    digits: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Shape {
    /// 2026-12-08 or 2026/12/08.
    YearFirst {
        year: Part,
        month: Part,
        day: Part,
        separator: char,
    },
    /// 12/08/2026: which of the first two is the month depends on the column.
    Numeric {
        first: Part,
        second: Part,
        year: Part,
        separator: char,
    },
    /// 8 Dec 2026, 8-Dec-2026, Dec 8, 2026, December 8, 2026.
    Named {
        day: Part,
        month: u32,
        year: Part,
        /// The date with `{d}` and `{m}` for the day and month codes.
        pattern: String,
        month_code: &'static str,
    },
}

#[derive(Debug, Clone, PartialEq)]
struct Time {
    day_fraction: f64,
    /// The hour's digits, so `9:30` and `09:30` keep their own format.
    hour_digits: usize,
    /// The number format after the hour code, such as `:mm AM/PM`.
    rest: &'static str,
    lead: &'static str,
    tail: &'static str,
}

#[derive(Debug, Clone, PartialEq)]
struct TextDate {
    shape: Shape,
    time: Option<Time>,
}

/// A cell of a date column, as the number and format a spreadsheet stores.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct DateCell {
    pub serial: f64,
    pub number_format: String,
}

#[derive(Debug, Default)]
struct ColumnScan {
    heading_cells: usize,
    dates: usize,
    rejected: bool,
    month_first: bool,
    day_first: bool,
    /// A date that reads as two different days, depending on the order.
    either_order: bool,
    short_year: bool,
    short_month: bool,
    short_day: bool,
    short_hour: bool,
    named_month: bool,
    zero_led_day: bool,
}

/// How to read every date in one column.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ColumnDates {
    order: Order,
    month_digits: usize,
    day_digits: usize,
    hour_digits: usize,
}

/// First pass over a file: decides which columns hold dates.
#[derive(Debug, Default)]
pub(super) struct DateColumnScan {
    columns: Vec<ColumnScan>,
}

impl DateColumnScan {
    pub(super) fn add(&mut self, column: usize, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        if self.columns.len() <= column {
            self.columns.resize_with(column + 1, ColumnScan::default);
        }
        let scan = &mut self.columns[column];
        if scan.rejected {
            return;
        }
        let Some(date) = parse(text) else {
            scan.heading_cells += 1;
            scan.rejected = scan.dates > 0 || scan.heading_cells > MAX_HEADING_CELLS;
            return;
        };
        scan.dates += 1;
        match &date.shape {
            Shape::YearFirst { month, day, .. } => {
                scan.short_month |= month.digits == 1;
                scan.short_day |= day.digits == 1;
            }
            Shape::Named { day, .. } => {
                scan.named_month = true;
                scan.short_day |= day.digits == 1;
                scan.zero_led_day |= day.digits == 2 && day.number < 10;
            }
            Shape::Numeric {
                first,
                second,
                year,
                ..
            } => {
                scan.short_year |= year.digits != 4;
                match (first.number > 12, second.number > 12) {
                    (true, _) => scan.day_first = true,
                    (_, true) => scan.month_first = true,
                    _ => scan.either_order |= first.number != second.number,
                }
                // Which one is the day may not be known yet, and both are
                // padded alike.
                let short = first.digits == 1 || second.digits == 1;
                scan.short_month |= short;
                scan.short_day |= short;
            }
        }
        scan.short_hour |= date.time.is_some_and(|time| time.hour_digits == 1);
        // 13/01/2026 next to 01/13/2026: no one order reads both.
        scan.rejected = scan.day_first && scan.month_first;
    }

    pub(super) fn finish(self) -> DateColumns {
        let mut found = DateColumns::default();
        for (column, scan) in self.columns.into_iter().enumerate() {
            if scan.rejected || scan.dates == 0 {
                continue;
            }
            let unknown_order = scan.either_order && !scan.day_first && !scan.month_first;
            if unknown_order || scan.short_year {
                found.unclear.push(column);
                continue;
            }
            let digits = |short: bool| if short { 1 } else { 2 };
            found.columns.insert(
                column,
                ColumnDates {
                    order: if scan.day_first {
                        Order::DayFirst
                    } else {
                        Order::MonthFirst
                    },
                    month_digits: digits(scan.short_month),
                    // "11 July 2026" shows no padding either way; people
                    // write such dates without it.
                    day_digits: digits(scan.short_day || (scan.named_month && !scan.zero_led_day)),
                    hour_digits: digits(scan.short_hour),
                },
            );
        }
        found
    }
}

/// What the first pass found; reads the cells on the second.
#[derive(Debug, Default)]
pub(super) struct DateColumns {
    columns: BTreeMap<usize, ColumnDates>,
    /// Columns, counted from 0, whose dates can be read in two ways.
    pub unclear: Vec<usize>,
}

impl DateColumns {
    pub(super) fn cell(&self, column: usize, text: &str) -> Option<DateCell> {
        let dates = self.columns.get(&column)?;
        let date = parse(text)?;
        dates.read(&date)
    }
}

impl ColumnDates {
    fn read(&self, date: &TextDate) -> Option<DateCell> {
        let month_code = if self.month_digits == 1 { "m" } else { "mm" };
        let day_code = if self.day_digits == 1 { "d" } else { "dd" };
        let (year, month, day, mut number_format) = match &date.shape {
            Shape::YearFirst {
                year,
                month,
                day,
                separator,
            } => (
                year.number,
                month.number,
                day.number,
                format!("yyyy{separator}{month_code}{separator}{day_code}"),
            ),
            Shape::Numeric {
                first,
                second,
                year,
                separator,
            } => match self.order {
                Order::MonthFirst => (
                    year.number,
                    first.number,
                    second.number,
                    format!("{month_code}{separator}{day_code}{separator}yyyy"),
                ),
                Order::DayFirst => (
                    year.number,
                    second.number,
                    first.number,
                    format!("{day_code}{separator}{month_code}{separator}yyyy"),
                ),
            },
            Shape::Named {
                day,
                month,
                year,
                pattern,
                month_code,
            } => (
                year.number,
                *month,
                day.number,
                pattern.replace("{d}", day_code).replace("{m}", month_code),
            ),
        };
        let mut serial = date_serial(year, month, day)?;
        if let Some(time) = &date.time {
            serial += time.day_fraction;
            number_format.push_str(time.lead);
            number_format.push_str(if self.hour_digits == 1 { "h" } else { "hh" });
            number_format.push_str(time.rest);
            number_format.push_str(time.tail);
        }
        Some(DateCell {
            serial,
            number_format,
        })
    }
}

/// Excel's day number. Dates before March 1900 are left as text: Excel counts
/// a 29 February 1900 that never was, and its numbers there are one off.
fn date_serial(year: u32, month: u32, day: u32) -> Option<f64> {
    let date = chrono::NaiveDate::from_ymd_opt(i32::try_from(year).ok()?, month, day)?;
    if date < chrono::NaiveDate::from_ymd_opt(1900, 3, 1)? {
        return None;
    }
    let epoch = chrono::NaiveDate::from_ymd_opt(1899, 12, 30)?;
    Some((date - epoch).num_days() as f64)
}

fn parse(text: &str) -> Option<TextDate> {
    let text = text.trim();
    // Most cells are not dates; a date has a digit and a known length.
    if text.len() < 6 || text.len() > 40 || !text.is_ascii() || !text.contains(['-', '/', '.', ' '])
    {
        return None;
    }
    let (date, time) = split_time(text)?;
    let shape = numeric_shape(date).or_else(|| named_shape(date))?;
    // A real day in at least one order: 31/02/2026 and 45/45/2026 are not.
    let real = match &shape {
        Shape::YearFirst {
            year, month, day, ..
        } => date_serial(year.number, month.number, day.number).is_some(),
        Shape::Named {
            year, month, day, ..
        } => date_serial(year.number, *month, day.number).is_some(),
        Shape::Numeric {
            first,
            second,
            year,
            ..
        } => {
            let year = if year.digits == 4 {
                year.number
            } else {
                2000 + year.number
            };
            date_serial(year, first.number, second.number).is_some()
                || date_serial(year, second.number, first.number).is_some()
        }
    };
    real.then_some(TextDate { shape, time })
}

/// Splits "2026-12-08 09:30" or "2026-12-08T09:30:00Z". A time that has
/// anything else in it, such as "+02:00", refuses the whole cell: a date cell
/// has no place for a time zone.
fn split_time(text: &str) -> Option<(&str, Option<Time>)> {
    let Some(colon) = text.find(':') else {
        return Some((text, None));
    };
    let hour_start = text[..colon]
        .rfind(|c: char| !c.is_ascii_digit())
        .map(|index| index + 1)?;
    let date = &text[..hour_start - 1];
    let lead = match text.as_bytes()[hour_start - 1] {
        b' ' => " ",
        b'T' if date.ends_with(|c: char| c.is_ascii_digit()) => "\"T\"",
        _ => return None,
    };
    let mut clock = &text[hour_start..];
    let mut tail = "";
    let mut half_day = None;
    if lead == " " {
        let upper = clock.to_ascii_uppercase();
        for (suffix, afternoon) in [("AM", false), ("PM", true)] {
            if upper.ends_with(suffix) {
                clock = &clock[..clock.len() - 2];
                tail = if clock.ends_with(' ') {
                    " AM/PM"
                } else {
                    "AM/PM"
                };
                clock = clock.trim_end();
                half_day = Some(afternoon);
            }
        }
    } else if let Some(utc) = clock.strip_suffix('Z') {
        clock = utc;
        tail = "\"Z\"";
    }
    let mut parts = clock.split(':');
    let hour = part(parts.next()?, 2)?;
    let minute = part(parts.next()?, 2).filter(|p| p.digits == 2 && p.number < 60)?;
    let second = match parts.next() {
        Some(text) => Some(part(text, 2).filter(|p| p.digits == 2 && p.number < 60)?),
        None => None,
    };
    if parts.next().is_some() {
        return None;
    }
    let hours = match half_day {
        None if hour.number < 24 => hour.number,
        Some(afternoon) if (1..=12).contains(&hour.number) => {
            hour.number % 12 + if afternoon { 12 } else { 0 }
        }
        _ => return None,
    };
    let seconds = hours * 3600 + minute.number * 60 + second.map_or(0, |s| s.number);
    Some((
        date.trim_end(),
        Some(Time {
            day_fraction: f64::from(seconds) / 86_400.0,
            hour_digits: hour.digits,
            rest: if second.is_some() { ":mm:ss" } else { ":mm" },
            lead,
            tail,
        }),
    ))
}

fn part(text: &str, max_digits: usize) -> Option<Part> {
    if text.is_empty() || text.len() > max_digits || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(Part {
        number: text.parse().ok()?,
        digits: text.len(),
    })
}

fn numeric_shape(text: &str) -> Option<Shape> {
    let separator = text.chars().find(|c| !c.is_ascii_digit())?;
    if !matches!(separator, '-' | '/' | '.') {
        return None;
    }
    let mut parts = text.split(separator);
    let (first, second, third) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    if first.len() == 4 {
        return Some(Shape::YearFirst {
            year: part(first, 4)?,
            month: part(second, 2)?,
            day: part(third, 2)?,
            separator,
        });
    }
    // A two-digit year only with slashes: 1.2.26 and 10-20-30 are as likely
    // to be versions and part numbers.
    let year = part(third, 4).filter(|y| y.digits == 4 || (y.digits == 2 && separator == '/'))?;
    Some(Shape::Numeric {
        first: part(first, 2)?,
        second: part(second, 2)?,
        year,
        separator,
    })
}

fn named_shape(text: &str) -> Option<Shape> {
    let words: Vec<&str> = if text.contains(' ') {
        text.split(' ').collect()
    } else {
        text.split('-').collect()
    };
    let [first, second, year] = words[..] else {
        return None;
    };
    let year = part(year, 4).filter(|year| year.digits == 4)?;
    let separator = if text.contains(' ') { ' ' } else { '-' };
    let (day, month, comma) = if first.starts_with(|c: char| c.is_ascii_digit()) {
        let month = second.strip_suffix(',').unwrap_or(second);
        (first, month, if month == second { "" } else { "," })
    } else {
        let day = second.strip_suffix(',').unwrap_or(second);
        (day, first, if day == second { "" } else { "," })
    };
    let pattern = if first.starts_with(|c: char| c.is_ascii_digit()) {
        format!("{{d}}{separator}{{m}}{comma}{separator}yyyy")
    } else {
        format!("{{m}}{separator}{{d}}{comma}{separator}yyyy")
    };
    let name = month.to_ascii_lowercase();
    let index = MONTHS
        .iter()
        .position(|full| name == *full || name == full[..3])?;
    Some(Shape::Named {
        day: part(day, 2)?,
        month: index as u32 + 1,
        year,
        pattern,
        month_code: if name.len() == 3 { "mmm" } else { "mmmm" },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(cells: &[&str]) -> DateColumns {
        let mut scan = DateColumnScan::default();
        for cell in cells {
            scan.add(0, cell);
        }
        scan.finish()
    }

    fn read(cells: &[&str]) -> Vec<Option<(f64, String)>> {
        let columns = scan(cells);
        cells
            .iter()
            .map(|cell| {
                columns
                    .cell(0, cell)
                    .map(|date| (date.serial, date.number_format))
            })
            .collect()
    }

    #[test]
    fn clear_date_columns_become_dates_in_the_way_they_were_written() {
        for (text, serial, format) in [
            ("2026-12-08", 46364.0, "yyyy-mm-dd"),
            ("2026/12/08", 46364.0, "yyyy/mm/dd"),
            ("8 Dec 2026", 46364.0, "d mmm yyyy"),
            ("8-Dec-2026", 46364.0, "d-mmm-yyyy"),
            ("Dec 8, 2026", 46364.0, "mmm d, yyyy"),
            ("December 08, 2026", 46364.0, "mmmm dd, yyyy"),
            ("11 July 2026", 46214.0, "d mmmm yyyy"),
            ("12/25/2026", 46381.0, "mm/dd/yyyy"),
            ("25.12.2026", 46381.0, "dd.mm.yyyy"),
            ("2026-12-08 12:00", 46364.5, "yyyy-mm-dd hh:mm"),
            (
                "2026-12-08T06:00:00Z",
                46364.25,
                "yyyy-mm-dd\"T\"hh:mm:ss\"Z\"",
            ),
            ("12/25/2026 6:00 PM", 46381.75, "mm/dd/yyyy h:mm AM/PM"),
        ] {
            assert_eq!(
                read(&["Date", text, ""]),
                [None, Some((serial, format.to_string())), None],
                "{text}"
            );
        }
    }

    #[test]
    fn one_clear_row_settles_the_order_for_its_column() {
        let day_first = read(&["Paid", "03/04/2026", "25/04/2026"]);
        assert_eq!(day_first[1].as_ref().unwrap().0, 46115.0); // 3 April
        assert_eq!(day_first[1].as_ref().unwrap().1, "dd/mm/yyyy");
        let month_first = read(&["Paid", "3/4/2026", "4/25/2026"]);
        assert_eq!(month_first[1].as_ref().unwrap().0, 46085.0); // 4 March
        assert_eq!(month_first[1].as_ref().unwrap().1, "m/d/yyyy");
    }

    #[test]
    fn unclear_dates_stay_text_and_are_reported() {
        for cells in [
            &["Date", "03/04/2026", "05/06/2026"][..],
            // The order is clear here, but a two-digit year is not.
            &["Date", "12/25/26"][..],
        ] {
            let columns = scan(cells);
            assert_eq!(columns.unclear, [0], "{cells:?}");
            assert!(columns.cell(0, cells[1]).is_none(), "{cells:?}");
        }
    }

    #[test]
    fn codes_and_mixed_columns_stay_text_without_a_report() {
        for cells in [
            &["Part", "10-20-30", "1.2.26"][..],
            &["Id", "2026-12-08", "A-17"][..],
            &["Id", "2026-13-08"][..],
            &["Date", "13/01/2026", "01/13/2026"][..],
            &["Phone", "555-01-2026"][..],
            &["Period", "2026-12"][..],
            &["Sent", "2026-12-08T10:00:00+02:00"][..],
            &["Old", "1899-12-31"][..],
            &["Day", "30 Feb 2026"][..],
            &["Name", "May 5 people"][..],
        ] {
            let columns = scan(cells);
            assert!(columns.unclear.is_empty(), "{cells:?}");
            assert!(columns.columns.is_empty(), "{cells:?}");
        }
    }

    #[test]
    fn title_lines_above_the_heading_do_not_hide_a_date_column() {
        let cells = ["Statement", "Account 1", "Date", "2026-12-08"];
        assert_eq!(read(&cells)[3].as_ref().unwrap().0, 46364.0);
        let mut codes = vec!["code"; MAX_HEADING_CELLS + 1];
        codes.push("2026-12-08");
        assert!(read(&codes).iter().all(Option::is_none));
    }
}
