//! Compare explicitly scaled dollar amounts before lexical evidence ranking.
//! This does not infer units from unseen table headers or pair values to columns.

use regex::Regex;
use rust_decimal::Decimal;
use std::borrow::Cow;
use std::sync::LazyLock;

static AMOUNT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?<sign>[-−(])?[ \t]*\$[ \t]*(?<value>(?:[0-9]{1,3}(?:,[0-9]{3})+|[0-9]+)(?:\.[0-9]+)?)(?<close_value>\))?[ \t]*(?<scale>thousand|million|billion|trillion|bn|mn|mm|k|m|b)\b(?<close_amount>\))?")
        .expect("scaled dollars")
});

#[derive(PartialEq, Eq)]
struct Dollars(Decimal);

fn amounts(text: &str) -> Option<Vec<Dollars>> {
    AMOUNT
        .captures_iter(text)
        .map(|m| {
            let matched = m.get(0)?;
            let start =
                matched.start() + matched.as_str().len() - matched.as_str().trim_start().len();
            if text[..start].ends_with(|c: char| c.is_alphanumeric() || c == '+') {
                return None; // e.g. C$ or HK$, not an unqualified dollar amount
            }
            let sign = m.name("sign").map(|s| s.as_str());
            let closings = usize::from(m.name("close_value").is_some())
                + usize::from(m.name("close_amount").is_some());
            if closings > 1 || (sign == Some("(")) != (closings == 1) {
                return None;
            }
            let number = m["value"].replace(',', "").parse::<Decimal>().ok()?;
            let scale = match m["scale"].to_ascii_lowercase().as_str() {
                "thousand" | "k" => 1_000,
                "million" | "mn" | "mm" | "m" => 1_000_000,
                "billion" | "bn" | "b" => 1_000_000_000,
                "trillion" => 1_000_000_000_000i64,
                _ => return None,
            };
            let amount = number.checked_mul(Decimal::from(scale))?;
            Some(Dollars(if sign.is_some() { -amount } else { amount }))
        })
        .collect()
}

static PERIOD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:[12][0-9]{3}|(?:three|six|nine|twelve|3|6|9|12)[ -]+months?|(?:first|second|third|fourth)[ -]+quarter|q[1-4])\b").expect("explicit periods")
});

static BASIS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:pro[ -]+forma|actual|companywide|consolidated|segment|adjusted|unaudited|preliminary|estimated)\b")
        .expect("explicit accounting basis")
});

/// Words that turn one metric into another ("revenue" and "cost of revenue").
/// Claim and evidence must hold the same ones, as with period and basis.
static QUALIFIER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:cost|deferred|unearned|accrued|net|gross|operating|comprehensive|basic|diluted)\b")
        .expect("metric qualifiers")
});

static NEGATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(?:not|never|excluding)\b").expect("explicit negation"));

fn labels(pattern: &Regex, text: &str) -> Vec<String> {
    let mut labels: Vec<_> = pattern
        .find_iter(text)
        .map(|m| m.as_str().to_ascii_lowercase().replace(['-', ' '], ""))
        .collect();
    for label in &mut labels {
        // Treat numeric and spelled durations alike.
        for (word, digit) in [
            ("three", "3"),
            ("six", "6"),
            ("nine", "9"),
            ("twelve", "12"),
        ] {
            if let Some(tail) = label.strip_prefix(word) {
                *label = format!("{digit}{tail}");
                break;
            }
        }
    }
    labels.sort();
    labels.dedup();
    labels
}

pub(super) struct ClaimAmounts {
    focus: Option<String>,
    dollars: Option<Vec<Dollars>>,
    periods: Vec<String>,
    basis: Vec<String>,
    qualifiers: Vec<String>,
}

impl ClaimAmounts {
    pub(super) fn new(claim: &str) -> Self {
        let focus = AMOUNT
            .is_match(claim)
            .then(|| AMOUNT.replace_all(claim, " ").into_owned());
        let dollars = focus
            .as_ref()
            .filter(|_| claim.matches('$').count() == 1 && !NEGATION.is_match(claim))
            .and_then(|_| amounts(claim));
        let periods = focus.as_ref().map_or_else(Vec::new, |s| labels(&PERIOD, s));
        let basis = focus.as_ref().map_or_else(Vec::new, |s| labels(&BASIS, s));
        let qualifiers = focus
            .as_ref()
            .map_or_else(Vec::new, |s| labels(&QUALIFIER, s));
        Self {
            focus,
            dollars,
            periods,
            basis,
            qualifiers,
        }
    }

    pub(super) fn is_explicit(&self) -> bool {
        self.focus.is_some()
    }

    pub(super) fn matches(&self, candidate: &str) -> bool {
        if !self.is_explicit() {
            return true;
        }
        // A generic prose anchor is not evidence for ambiguous multi-value
        // rows. Structured table provenance is needed to pair columns safely.
        let Some(claim) = self.dollars.as_ref().filter(|dollars| dollars.len() == 1) else {
            return false;
        };
        if candidate.matches('$').count() != 1
            || NEGATION.is_match(candidate)
            || amounts(candidate).as_ref() != Some(claim)
        {
            return false;
        }
        let residual = self.without_amounts(candidate);
        labels(&PERIOD, &residual) == self.periods
            && labels(&BASIS, &residual) == self.basis
            && labels(&QUALIFIER, &residual) == self.qualifiers
    }

    pub(super) fn focus_without_amounts(&self) -> Option<Cow<'_, str>> {
        self.focus
            .as_deref()
            .map(|text| PERIOD.replace_all(text, " "))
    }

    pub(super) fn metric_context<'a>(&self, text: &'a str) -> Cow<'a, str> {
        match self.without_amounts(text) {
            Cow::Borrowed(text) if !self.is_explicit() => Cow::Borrowed(text),
            residual => Cow::Owned(PERIOD.replace_all(&residual, " ").into_owned()),
        }
    }

    fn without_amounts<'a>(&self, text: &'a str) -> Cow<'a, str> {
        if self.is_explicit() {
            AMOUNT.replace_all(text, " ")
        } else {
            Cow::Borrowed(text)
        }
    }
}
