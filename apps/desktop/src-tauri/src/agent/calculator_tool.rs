use super::tools::{Tool, ToolResult};
use super::types::ToolCategory;
use async_trait::async_trait;
use chrono::NaiveDate;
use rust_decimal::prelude::{FromPrimitive, ToPrimitive};
use rust_decimal::Decimal;
use serde_json::Value;
use std::collections::HashSet;
use std::str::FromStr;

const DEFAULT_DECIMAL_PLACES: u32 = 6;
const MAX_DECIMAL_PLACES: u32 = 28;
const MAX_EXPRESSION_LEN: usize = 2000;
const MAX_CALCULATIONS_PER_CALL: usize = 32;
const MAX_CASH_FLOWS: usize = 1000;
const DEFAULT_TOLERANCE: f64 = 0.000001;
const DEFAULT_MAX_ITERATIONS: u32 = 100;
const MIN_RATE: f64 = -0.999999999;

pub struct CalculatorTool;

impl CalculatorTool {
    pub fn new() -> Self {
        Self
    }
}

impl Default for CalculatorTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for CalculatorTool {
    fn name(&self) -> &str {
        "calculator"
    }

    fn description(&self) -> &str {
        "Evaluate named arithmetic calculations, or solve NPV or IRR over a \
cash-flow series. Use this for any arithmetic you would otherwise state from \
memory. Expressions are exact decimal and support fractional exponents, so \
discounting, compounding and stub periods are one expression: present value \
is amount / (1 + rate)^periods, and a nominal rate compounded m times per \
period is (1 + rate/m)^(periods*m). Use the finance mode for NPV and IRR, \
which need a series or a solver."
    }

    // OpenAI rejects tool schemas whose TOP LEVEL is not a plain object —
    // no oneOf/anyOf/allOf/enum/const/not beside "type": "object" (nested
    // occurrences inside properties are fine). The mode-conditional rules
    // live in prose and are enforced exactly by `calculate()` at runtime.
    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "mode": {
                    "type": "string",
                    "enum": ["expression", "finance"],
                    "description": "Use expression for one or many named arithmetic calculations (requires 'calculations'); use finance for a typed financial operation (requires 'operation' and 'arguments')."
                },
                "calculations": {
                    "type": "object",
                    "description": "Required when mode is expression. Named arithmetic expressions. Operators: +, -, *, /, ^, parentheses. Functions: sqrt, square, cube, abs, pow, round. Exponents may be fractional, so (1+rate)^(days/365) discounts a stub period.",
                    "minProperties": 1,
                    "maxProperties": 32,
                    "additionalProperties": { "type": "string" }
                },
                "operation": {
                    "type": "string",
                    "enum": ["npv", "irr"],
                    "description": "Required when mode is finance."
                },
                "arguments": {
                    "type": "object",
                    "description": "Required when mode is finance. npv requires rate and cashFlows (startPeriod optional, undated flows only); irr requires cashFlows (guess, tolerance, maxIterations optional). Decimal values may be JSON numbers or decimal strings.",
                    "properties": {
                        "rate": decimal_schema(),
                        "cashFlows": cash_flow_schema(),
                        "startPeriod": integer_schema(0),
                        "guess": decimal_schema(),
                        "tolerance": decimal_schema(),
                        "maxIterations": integer_schema(1)
                    }
                },
                "rounding": {
                    "type": "object",
                    "properties": {
                        "decimalPlaces": {
                            "type": "integer",
                            "minimum": 0,
                            "maximum": 28,
                            "default": 6
                        }
                    }
                }
            },
            "required": ["mode"]
        })
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Read
    }

    fn side_effects(&self) -> &str {
        "Read-only. Performs deterministic calculations only."
    }

    async fn execute(&self, input: Value) -> ToolResult {
        match calculate(input.clone()) {
            Ok(result) => ToolResult::ok(result),
            Err(error) => ToolResult::error(error),
        }
    }
}

fn decimal_schema() -> Value {
    serde_json::json!({ "oneOf": [{ "type": "number" }, { "type": "string" }] })
}

fn integer_schema(minimum: u32) -> Value {
    serde_json::json!({ "type": "integer", "minimum": minimum })
}

/// One cash-flow argument for both operations: bare amounts for evenly
/// spaced periods, or `{date, amount}` objects for actual dates.
///
/// The dates are optional rather than a second operation, and they ride
/// on the amounts rather than in a parallel `dates` array — a parallel
/// array is one more thing to keep the same length as the amounts.
fn cash_flow_schema() -> Value {
    serde_json::json!({
        "type": "array",
        "minItems": 1,
        "maxItems": 1000,
        "description": "Either bare amounts, one per evenly spaced period, or {date, amount} objects with YYYY-MM-DD dates. Do not mix the two forms in one call. Dates change the unit of the answer: without dates the rate is per period, with dates it is annual on an actual/365 basis.",
        "items": {
            "oneOf": [
                { "type": "number" },
                { "type": "string" },
                {
                    "type": "object",
                    "properties": {
                        "date": { "type": "string", "format": "date" },
                        "amount": decimal_schema()
                    },
                    "required": ["date", "amount"],
                    "additionalProperties": false
                }
            ]
        }
    })
}

fn calculate(input: Value) -> Result<Value, String> {
    let decimal_places = decimal_places(&input)?;
    let mode = input
        .get("mode")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing required parameter 'mode'".to_string())?;

    let mut warnings = Vec::new();
    match mode {
        "expression" | "expressions" => {
            let calculations = calculation_inputs(&input, mode, &mut warnings)?;
            calculate_expressions(input, calculations, decimal_places, warnings)
        }
        "finance" => {
            let operation = input
                .get("operation")
                .and_then(Value::as_str)
                .ok_or_else(|| "finance mode requires 'operation'".to_string())?;
            let arguments = if let Some(arguments) =
                input.get("arguments").and_then(Value::as_object)
            {
                arguments
            } else if let Some(values) = input.get("values").and_then(Value::as_object) {
                warnings.push("Deprecated input 'values' accepted; use 'arguments'.".to_string());
                values
            } else {
                return Err("finance mode requires object parameter 'arguments'".to_string());
            };
            let (formula, result) = finance(operation, arguments, &mut warnings)?;
            let rounded = result.round_dp(decimal_places).normalize().to_string();
            Ok(serde_json::json!({
                "originalInput": input,
                "results": {
                    (operation): { "normalizedFormula": formula.clone(), "result": rounded.clone() }
                },
                "normalizedFormula": formula,
                "result": rounded,
                "decimalPlaces": decimal_places,
                "warnings": warnings,
            }))
        }
        other => Err(format!(
            "unsupported mode '{other}'. Expected 'expression' or 'finance'"
        )),
    }
}

fn calculation_inputs(
    input: &Value,
    mode: &str,
    warnings: &mut Vec<String>,
) -> Result<serde_json::Map<String, Value>, String> {
    if let Some(calculations) = input.get("calculations").and_then(Value::as_object) {
        return Ok(calculations.clone());
    }
    if let Some(expression) = input.get("expression").and_then(Value::as_str) {
        warnings
            .push("Deprecated input 'expression' accepted; use named 'calculations'.".to_string());
        return Ok(serde_json::Map::from_iter([(
            "result".to_string(),
            Value::String(expression.to_string()),
        )]));
    }
    if let Some(expressions) = input.get("expressions").and_then(Value::as_object) {
        warnings.push(
            "Deprecated input 'expressions' accepted; use 'mode': 'expression' with 'calculations'."
                .to_string(),
        );
        return Ok(expressions.clone());
    }
    if mode == "expressions" {
        return Err("legacy expressions mode requires object parameter 'expressions'".to_string());
    }
    Err("expression mode requires object parameter 'calculations'".to_string())
}

fn calculate_expressions(
    input: Value,
    calculations: serde_json::Map<String, Value>,
    decimal_places: u32,
    warnings: Vec<String>,
) -> Result<Value, String> {
    if calculations.is_empty() {
        return Err("'calculations' must contain at least one named expression".to_string());
    }
    if calculations.len() > MAX_CALCULATIONS_PER_CALL {
        return Err(format!(
            "'calculations' contains too many entries; maximum is {MAX_CALCULATIONS_PER_CALL}"
        ));
    }

    let mut results = serde_json::Map::new();
    for (name, value) in calculations {
        let expression = value
            .as_str()
            .ok_or_else(|| format!("expression '{name}' must be a string"))?
            .trim();
        if expression.is_empty() {
            return Err(format!("expression '{name}' must not be empty"));
        }
        if expression.len() > MAX_EXPRESSION_LEN {
            return Err(format!(
                "expression '{name}' is too long; maximum length is {MAX_EXPRESSION_LEN}"
            ));
        }
        let result = Parser::new(expression)?.parse()?;
        results.insert(
            name.clone(),
            serde_json::json!({
                "normalizedFormula": expression,
                "result": result.round_dp(decimal_places).normalize().to_string(),
            }),
        );
    }

    let mut output = serde_json::json!({
        "originalInput": input,
        "results": results,
        "decimalPlaces": decimal_places,
        "warnings": warnings,
    });
    if let Some(single) = output["results"].get("result").cloned() {
        output["normalizedFormula"] = single["normalizedFormula"].clone();
        output["result"] = single["result"].clone();
    }
    Ok(output)
}

fn decimal_places(input: &Value) -> Result<u32, String> {
    let Some(rounding) = input.get("rounding") else {
        return Ok(DEFAULT_DECIMAL_PLACES);
    };
    let Some(value) = rounding
        .get("decimalPlaces")
        .or_else(|| rounding.get("decimal_places"))
    else {
        return Ok(DEFAULT_DECIMAL_PLACES);
    };
    let places = match value {
        Value::Number(n) => n
            .as_u64()
            .ok_or_else(|| "rounding.decimalPlaces must be a non-negative integer".to_string())?,
        Value::String(s) => s
            .parse::<u64>()
            .map_err(|_| "rounding.decimalPlaces must be a non-negative integer".to_string())?,
        _ => return Err("rounding.decimalPlaces must be a non-negative integer".to_string()),
    };
    if places > MAX_DECIMAL_PLACES as u64 {
        return Err(format!(
            "rounding.decimalPlaces must be <= {MAX_DECIMAL_PLACES}"
        ));
    }
    Ok(places as u32)
}

fn finance(
    operation: &str,
    values: &serde_json::Map<String, Value>,
    warnings: &mut Vec<String>,
) -> Result<(String, Decimal), String> {
    let flows = parse_cash_flows(values)?;
    match operation {
        "npv" => {
            let rate = required_decimal(values, &["rate"])?;
            let periods = flows.periods(optional_u32(values, &["startPeriod", "start_period"])?)?;
            let total = npv_decimal(&periods, rate)?;
            if flows.dated {
                warnings.push(
                    "Dated NPV discounts by actual days / 365; fractional exponents are computed to decimal precision, not exactly."
                        .to_string(),
                );
            }
            Ok((flows.npv_formula(rate), total))
        }
        "irr" => {
            validate_conventional_cash_flows(&flows.amounts())?;
            let periods = flows.periods(None)?;
            if periods.iter().all(|(t, _)| t.is_zero()) {
                return Err("irr requires cash flows in at least two periods".to_string());
            }
            let guess = optional_decimal(values, &["guess"])?
                .and_then(|d| d.to_f64())
                .unwrap_or(0.1);
            let tolerance = optional_decimal(values, &["tolerance"])?
                .and_then(|d| d.to_f64())
                .unwrap_or(DEFAULT_TOLERANCE);
            let max_iterations = optional_u32(values, &["maxIterations", "max_iterations"])?
                .unwrap_or(DEFAULT_MAX_ITERATIONS);
            let numeric = periods
                .iter()
                .map(|(t, amount)| {
                    Ok((
                        t.to_f64()
                            .ok_or_else(|| "a cash flow period is out of range".to_string())?,
                        amount.to_f64().ok_or_else(|| {
                            "cashFlows contain a value too large for IRR".to_string()
                        })?,
                    ))
                })
                .collect::<Result<Vec<_>, String>>()?;
            // Bracket and bisect in f64: it survives the extreme rates the
            // bracket search probes, where Decimal would overflow. The root
            // is then refined against the exact decimal cash flows.
            let approximate = solve_rate(
                |r| dated_npv_f64(&numeric, r),
                guess,
                tolerance,
                max_iterations,
            )?;
            let rate = refine_rate_decimal(&periods, decimal_from_f64(approximate, "IRR result")?)
                .unwrap_or(decimal_from_f64(approximate, "IRR result")?);
            warnings.push(if flows.dated {
                "IRR over dated cash flows is annualised on actual days / 365 and solved numerically."
                    .to_string()
            } else {
                "IRR is solved numerically and returned as a rate per period, not annualised."
                    .to_string()
            });
            Ok((flows.irr_formula(), rate))
        }
        other => Err(format!("unsupported finance operation '{other}'")),
    }
}

/// A cash-flow series, with or without dates.
struct CashFlows {
    dated: bool,
    /// (period offset, amount). Undated flows are 0, 1, 2, ...; dated
    /// flows are actual days since the first date divided by 365, so a
    /// stub period lands on a fractional exponent.
    entries: Vec<(Decimal, Decimal)>,
}

const DAYS_PER_YEAR: i64 = 365;

impl CashFlows {
    fn amounts(&self) -> Vec<Decimal> {
        self.entries.iter().map(|(_, amount)| *amount).collect()
    }

    /// The series shifted by `start_period`, which only applies to
    /// undated flows — a dated series already carries its own offsets.
    fn periods(&self, start_period: Option<u32>) -> Result<Vec<(Decimal, Decimal)>, String> {
        let Some(start) = start_period else {
            return Ok(self.entries.clone());
        };
        if self.dated {
            return Err("startPeriod does not apply to dated cash flows".to_string());
        }
        let offset = Decimal::from(start);
        self.entries
            .iter()
            .map(|(period, amount)| Ok((checked_add(*period, offset)?, *amount)))
            .collect()
    }

    fn npv_formula(&self, rate: Decimal) -> String {
        if self.dated {
            format!("sum(amount / (1 + {rate})^(days / {DAYS_PER_YEAR}))")
        } else {
            format!("sum(cashFlows[t] / (1 + {rate})^t)")
        }
    }

    fn irr_formula(&self) -> String {
        if self.dated {
            "irr(cashFlows by actual days / 365)".to_string()
        } else {
            "irr(cashFlows per period)".to_string()
        }
    }
}

/// Parse `cashFlows` in either form: bare amounts for evenly spaced
/// periods, or `{date, amount}` objects. Mixing the two is an error
/// rather than a guess.
fn parse_cash_flows(values: &serde_json::Map<String, Value>) -> Result<CashFlows, String> {
    let value = values
        .get("cashFlows")
        .or_else(|| values.get("cash_flows"))
        .ok_or_else(|| "missing required value 'cashFlows'".to_string())?;
    let array = value
        .as_array()
        .ok_or_else(|| "cashFlows must be an array".to_string())?;
    if array.is_empty() {
        return Err("cashFlows must contain at least one value".to_string());
    }
    if array.len() > MAX_CASH_FLOWS {
        return Err(format!("cashFlows is limited to {MAX_CASH_FLOWS} values"));
    }

    let dated = array[0].is_object();
    if array.iter().any(|item| item.is_object() != dated) {
        return Err(
            "cashFlows must be all bare amounts or all {date, amount} objects, not a mix"
                .to_string(),
        );
    }

    if !dated {
        let entries = array
            .iter()
            .enumerate()
            .map(|(index, item)| {
                Ok((
                    Decimal::from(index as u32),
                    decimal_from_value(item, &format!("cashFlows[{index}]"))?,
                ))
            })
            .collect::<Result<Vec<_>, String>>()?;
        return Ok(CashFlows {
            dated: false,
            entries,
        });
    }

    let mut seen = HashSet::new();
    let mut flows: Vec<(NaiveDate, Decimal)> = Vec::with_capacity(array.len());
    for (index, item) in array.iter().enumerate() {
        let object = item
            .as_object()
            .ok_or_else(|| format!("cashFlows[{index}] must be an object"))?;
        let date_raw = object
            .get("date")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("cashFlows[{index}].date is required"))?;
        let date = NaiveDate::parse_from_str(date_raw, "%Y-%m-%d")
            .map_err(|_| format!("cashFlows[{index}].date must be YYYY-MM-DD"))?;
        if !seen.insert(date) {
            return Err(format!("duplicate cash flow date: {date}"));
        }
        let amount = object
            .get("amount")
            .ok_or_else(|| format!("cashFlows[{index}].amount is required"))
            .and_then(|value| decimal_from_value(value, &format!("cashFlows[{index}].amount")))?;
        flows.push((date, amount));
    }
    flows.sort_by_key(|(date, _)| *date);

    let first_date = flows[0].0;
    let entries = flows
        .iter()
        .map(|(date, amount)| {
            let days = Decimal::from((*date - first_date).num_days());
            Ok((checked_div(days, Decimal::from(DAYS_PER_YEAR))?, *amount))
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(CashFlows {
        dated: true,
        entries,
    })
}

/// Net present value in `Decimal`, over whole or fractional periods.
fn npv_decimal(periods: &[(Decimal, Decimal)], rate: Decimal) -> Result<Decimal, String> {
    let base = Decimal::ONE + rate;
    let mut total = Decimal::ZERO;
    for (period, amount) in periods {
        let factor = pow_decimal(base, *period)?;
        total = checked_add(total, checked_div(*amount, factor)?)?;
    }
    Ok(total)
}

/// Newton refinement of a bracketed rate against the exact decimal cash
/// flows, so the answer is not capped at f64 precision. Returns `None`
/// when the step cannot be computed (overflow, zero derivative); the
/// caller keeps the bracketed rate in that case.
fn refine_rate_decimal(periods: &[(Decimal, Decimal)], start: Decimal) -> Option<Decimal> {
    const REFINEMENT_STEPS: usize = 8;

    let mut rate = start;
    for _ in 0..REFINEMENT_STEPS {
        let base = Decimal::ONE + rate;
        if base <= Decimal::ZERO {
            return None;
        }
        let value = npv_decimal(periods, rate).ok()?;
        if value.is_zero() {
            return Some(rate);
        }
        // d/dr sum(A / (1+r)^t) = sum(-t * A / (1+r)^(t+1))
        let mut derivative = Decimal::ZERO;
        for (period, amount) in periods {
            if period.is_zero() {
                continue;
            }
            let factor = pow_decimal(base, checked_add(*period, Decimal::ONE).ok()?).ok()?;
            let term = checked_div(checked_mul(*period, *amount).ok()?, factor).ok()?;
            derivative = checked_add(derivative, -term).ok()?;
        }
        if derivative.is_zero() {
            return None;
        }
        let step = checked_div(value, derivative).ok()?;
        let next = checked_add(rate, -step).ok()?;
        if next == rate {
            return Some(rate);
        }
        rate = next;
    }
    Some(rate)
}

fn required_decimal(
    values: &serde_json::Map<String, Value>,
    names: &[&str],
) -> Result<Decimal, String> {
    let value = names
        .iter()
        .find_map(|name| values.get(*name).map(|value| (*name, value)))
        .ok_or_else(|| format!("missing required value '{}'", names[0]))?;
    decimal_from_value(value.1, value.0)
}

fn optional_decimal(
    values: &serde_json::Map<String, Value>,
    names: &[&str],
) -> Result<Option<Decimal>, String> {
    match names
        .iter()
        .find_map(|name| values.get(*name).map(|value| (*name, value)))
    {
        Some((name, value)) => decimal_from_value(value, name).map(Some),
        None => Ok(None),
    }
}

fn optional_u32(
    values: &serde_json::Map<String, Value>,
    names: &[&str],
) -> Result<Option<u32>, String> {
    let Some((name, value)) = names
        .iter()
        .find_map(|name| values.get(*name).map(|value| (*name, value)))
    else {
        return Ok(None);
    };
    let decimal = decimal_from_value(value, name)?;
    if decimal.is_sign_negative() {
        return Err(format!("{name} must be non-negative"));
    }
    let Some(integer) = decimal.to_u32() else {
        return Err(format!("{name} must be a non-negative integer"));
    };
    if decimal != Decimal::from(integer) {
        return Err(format!("{name} must be a non-negative integer"));
    }
    Ok(Some(integer))
}

fn decimal_from_value(value: &Value, field: &str) -> Result<Decimal, String> {
    match value {
        Value::Number(number) => Decimal::from_str(&number.to_string())
            .map_err(|_| format!("{field} must be a valid decimal number")),
        Value::String(s) => Decimal::from_str(s.trim())
            .map_err(|_| format!("{field} must be a valid decimal number")),
        _ => Err(format!("{field} must be a decimal number or string")),
    }
}

fn decimal_from_f64(value: f64, label: &str) -> Result<Decimal, String> {
    Decimal::from_f64(value).ok_or_else(|| format!("{label} is not finite"))
}

fn checked_add(left: Decimal, right: Decimal) -> Result<Decimal, String> {
    left.checked_add(right)
        .ok_or_else(|| "calculation overflow".to_string())
}

fn checked_mul(left: Decimal, right: Decimal) -> Result<Decimal, String> {
    left.checked_mul(right)
        .ok_or_else(|| "calculation overflow".to_string())
}

fn checked_div(left: Decimal, right: Decimal) -> Result<Decimal, String> {
    if right.is_zero() {
        return Err("division by zero".to_string());
    }
    left.checked_div(right)
        .ok_or_else(|| "calculation overflow".to_string())
}

/// Raise `base` to any decimal `exponent`, keeping the exact path for
/// whole exponents.
///
/// Whole exponents use binary exponentiation, which is exact. Fractional
/// exponents — a stub period, a mid-year convention, a day-counted
/// discount factor — go through `checked_powd` (exp of ln), which is
/// approximate in the last places but stays in `Decimal` rather than
/// dropping the calculation to `f64`.
fn pow_decimal(base: Decimal, exponent: Decimal) -> Result<Decimal, String> {
    if exponent.fract().is_zero() {
        if let Some(whole) = exponent.to_i64() {
            return pow_decimal_i64(base, whole);
        }
    }
    if base <= Decimal::ZERO {
        return Err("a fractional exponent requires a positive base".to_string());
    }
    use rust_decimal::MathematicalOps;
    base.checked_powd(exponent)
        .ok_or_else(|| "calculation overflow".to_string())
}

fn pow_decimal_i64(base: Decimal, exponent: i64) -> Result<Decimal, String> {
    if exponent == 0 {
        return Ok(Decimal::ONE);
    }
    if exponent < 0 {
        return checked_div(Decimal::ONE, pow_decimal_i64(base, -exponent)?);
    }
    let mut result = Decimal::ONE;
    let mut factor = base;
    let mut n = exponent as u64;
    while n > 0 {
        if n & 1 == 1 {
            result = checked_mul(result, factor)?;
        }
        n >>= 1;
        if n > 0 {
            factor = checked_mul(factor, factor)?;
        }
    }
    Ok(result)
}

fn validate_conventional_cash_flows(cash_flows: &[Decimal]) -> Result<(), String> {
    if cash_flows.is_empty() {
        return Err("cashFlows must contain at least one value".to_string());
    }
    let signs = cash_flows
        .iter()
        .filter_map(|value| {
            if value.is_zero() {
                None
            } else if value.is_sign_positive() {
                Some(1)
            } else {
                Some(-1)
            }
        })
        .collect::<Vec<_>>();
    if !signs.contains(&1) || !signs.contains(&-1) {
        return Err(
            "cashFlows must include at least one positive and one negative value".to_string(),
        );
    }
    let sign_changes = signs.windows(2).filter(|pair| pair[0] != pair[1]).count();
    if sign_changes != 1 {
        return Err("cashFlows must be conventional with exactly one sign change".to_string());
    }
    Ok(())
}

fn dated_npv_f64(cash_flows: &[(f64, f64)], rate: f64) -> f64 {
    let base = 1.0 + rate;
    cash_flows
        .iter()
        .map(|(years, amount)| amount / base.powf(*years))
        .sum()
}

fn solve_rate<F>(
    evaluator: F,
    guess: f64,
    tolerance: f64,
    max_iterations: u32,
) -> Result<f64, String>
where
    F: Fn(f64) -> f64,
{
    if !guess.is_finite() {
        return Err("guess must be finite".to_string());
    }
    if !tolerance.is_finite() || tolerance <= 0.0 {
        return Err("tolerance must be greater than zero".to_string());
    }
    if max_iterations == 0 {
        return Err("maxIterations must be greater than zero".to_string());
    }
    let (mut low, mut high) = find_rate_bracket(&evaluator, guess)?;
    let mut f_low = evaluator(low);
    for _ in 0..max_iterations {
        let mid = (low + high) / 2.0;
        let f_mid = evaluator(mid);
        if !f_mid.is_finite() {
            return Err("rate solver produced a non-finite value".to_string());
        }
        if f_mid.abs() <= tolerance || (high - low).abs() <= tolerance {
            return Ok(mid);
        }
        if f_low.signum() == f_mid.signum() {
            low = mid;
            f_low = f_mid;
        } else {
            high = mid;
        }
    }
    Err("rate solver did not converge within maxIterations".to_string())
}

fn find_rate_bracket<F>(evaluator: &F, guess: f64) -> Result<(f64, f64), String>
where
    F: Fn(f64) -> f64,
{
    let mut candidates = vec![MIN_RATE, -0.9, -0.5, 0.0, 0.1, 0.5, 1.0];
    if guess > MIN_RATE {
        candidates.extend([guess - 1.0, guess, guess + 1.0]);
    }
    let mut upper = 2.0;
    while upper <= 1_000_000.0 {
        candidates.push(upper);
        upper *= 2.0;
    }
    candidates.retain(|rate| rate.is_finite() && *rate > MIN_RATE);
    candidates.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    candidates.dedup_by(|a, b| (*a - *b).abs() < f64::EPSILON);

    let mut previous: Option<(f64, f64)> = None;
    for rate in candidates {
        let value = evaluator(rate);
        if !value.is_finite() {
            continue;
        }
        if value.abs() <= DEFAULT_TOLERANCE {
            return Ok((rate, rate));
        }
        if let Some((previous_rate, previous_value)) = previous {
            if previous_value.signum() != value.signum() {
                return Ok((previous_rate, rate));
            }
        }
        previous = Some((rate, value));
    }
    Err("could not bracket a rate root".to_string())
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Number(Decimal),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    Caret,
    LParen,
    RParen,
    Comma,
    End,
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn new(input: &str) -> Result<Self, String> {
        Ok(Self {
            tokens: tokenize(input)?,
            pos: 0,
        })
    }

    fn parse(mut self) -> Result<Decimal, String> {
        let result = self.parse_add_sub()?;
        if !matches!(self.peek(), Token::End) {
            return Err("unexpected trailing input".to_string());
        }
        Ok(result)
    }

    fn parse_add_sub(&mut self) -> Result<Decimal, String> {
        let mut value = self.parse_mul_div()?;
        loop {
            match self.peek() {
                Token::Plus => {
                    self.advance();
                    value = checked_add(value, self.parse_mul_div()?)?;
                }
                Token::Minus => {
                    self.advance();
                    value = checked_add(value, -self.parse_mul_div()?)?;
                }
                _ => return Ok(value),
            }
        }
    }

    fn parse_mul_div(&mut self) -> Result<Decimal, String> {
        let mut value = self.parse_power()?;
        loop {
            match self.peek() {
                Token::Star => {
                    self.advance();
                    value = checked_mul(value, self.parse_power()?)?;
                }
                Token::Slash => {
                    self.advance();
                    value = checked_div(value, self.parse_power()?)?;
                }
                _ => return Ok(value),
            }
        }
    }

    fn parse_power(&mut self) -> Result<Decimal, String> {
        let value = self.parse_unary()?;
        if matches!(self.peek(), Token::Caret) {
            self.advance();
            let exponent = self.parse_power()?;
            return pow_decimal(value, exponent);
        }
        Ok(value)
    }

    fn parse_unary(&mut self) -> Result<Decimal, String> {
        match self.peek() {
            Token::Plus => {
                self.advance();
                self.parse_unary()
            }
            Token::Minus => {
                self.advance();
                Ok(-self.parse_unary()?)
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Result<Decimal, String> {
        match self.advance() {
            Token::Number(value) => Ok(value),
            Token::LParen => {
                let value = self.parse_add_sub()?;
                self.expect_rparen()?;
                Ok(value)
            }
            Token::Ident(name) => self.parse_function(name),
            other => Err(format!("unexpected token: {other:?}")),
        }
    }

    fn parse_function(&mut self, name: String) -> Result<Decimal, String> {
        self.expect_lparen()?;
        let first = self.parse_add_sub()?;
        match name.as_str() {
            "sqrt" => {
                self.expect_rparen()?;
                if first.is_sign_negative() {
                    return Err("sqrt requires a non-negative value".to_string());
                }
                let root = first
                    .to_f64()
                    .ok_or_else(|| "sqrt input is too large".to_string())?
                    .sqrt();
                decimal_from_f64(root, "sqrt result")
            }
            "square" => {
                self.expect_rparen()?;
                checked_mul(first, first)
            }
            "cube" => {
                self.expect_rparen()?;
                checked_mul(checked_mul(first, first)?, first)
            }
            "abs" => {
                self.expect_rparen()?;
                Ok(first.abs())
            }
            "pow" => {
                self.expect_comma()?;
                let exponent = self.parse_add_sub()?;
                self.expect_rparen()?;
                pow_decimal_i64(first, decimal_to_i64(exponent, "pow exponent")?)
            }
            "round" => {
                self.expect_comma()?;
                let places = decimal_to_u32(self.parse_add_sub()?, "round places")?;
                if places > MAX_DECIMAL_PLACES {
                    return Err(format!("round places must be <= {MAX_DECIMAL_PLACES}"));
                }
                self.expect_rparen()?;
                Ok(first.round_dp(places))
            }
            _ => Err(format!("unsupported function '{name}'")),
        }
    }

    fn peek(&self) -> Token {
        self.tokens.get(self.pos).cloned().unwrap_or(Token::End)
    }

    fn advance(&mut self) -> Token {
        let token = self.peek();
        self.pos += 1;
        token
    }

    fn expect_lparen(&mut self) -> Result<(), String> {
        match self.advance() {
            Token::LParen => Ok(()),
            _ => Err("expected '('".to_string()),
        }
    }

    fn expect_rparen(&mut self) -> Result<(), String> {
        match self.advance() {
            Token::RParen => Ok(()),
            _ => Err("expected ')'".to_string()),
        }
    }

    fn expect_comma(&mut self) -> Result<(), String> {
        match self.advance() {
            Token::Comma => Ok(()),
            _ => Err("expected ','".to_string()),
        }
    }
}

fn tokenize(input: &str) -> Result<Vec<Token>, String> {
    let chars = input.chars().collect::<Vec<_>>();
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if ch.is_whitespace() {
            index += 1;
            continue;
        }
        match ch {
            '+' => {
                tokens.push(Token::Plus);
                index += 1;
            }
            '-' => {
                tokens.push(Token::Minus);
                index += 1;
            }
            '*' => {
                tokens.push(Token::Star);
                index += 1;
            }
            '/' => {
                tokens.push(Token::Slash);
                index += 1;
            }
            '^' => {
                tokens.push(Token::Caret);
                index += 1;
            }
            '(' => {
                tokens.push(Token::LParen);
                index += 1;
            }
            ')' => {
                tokens.push(Token::RParen);
                index += 1;
            }
            ',' => {
                tokens.push(Token::Comma);
                index += 1;
            }
            '0'..='9' | '.' => {
                let start = index;
                let mut dot_count = 0;
                while index < chars.len() && (chars[index].is_ascii_digit() || chars[index] == '.')
                {
                    if chars[index] == '.' {
                        dot_count += 1;
                    }
                    index += 1;
                }
                if dot_count > 1 {
                    return Err("invalid number literal".to_string());
                }
                let raw = chars[start..index].iter().collect::<String>();
                let number = Decimal::from_str(&raw)
                    .map_err(|_| format!("invalid number literal '{raw}'"))?;
                tokens.push(Token::Number(number));
            }
            _ if ch.is_ascii_alphabetic() || ch == '_' => {
                let start = index;
                while index < chars.len()
                    && (chars[index].is_ascii_alphanumeric() || chars[index] == '_')
                {
                    index += 1;
                }
                tokens.push(Token::Ident(
                    chars[start..index]
                        .iter()
                        .collect::<String>()
                        .to_ascii_lowercase(),
                ));
            }
            _ => return Err(format!("unsupported character '{ch}'")),
        }
    }
    tokens.push(Token::End);
    Ok(tokens)
}

fn decimal_to_i64(value: Decimal, label: &str) -> Result<i64, String> {
    let Some(integer) = value.to_i64() else {
        return Err(format!("{label} must be an integer"));
    };
    if value != Decimal::from(integer) {
        return Err(format!("{label} must be an integer"));
    }
    Ok(integer)
}

fn decimal_to_u32(value: Decimal, label: &str) -> Result<u32, String> {
    if value.is_sign_negative() {
        return Err(format!("{label} must be non-negative"));
    }
    let Some(integer) = value.to_u32() else {
        return Err(format!("{label} must be a non-negative integer"));
    };
    if value != Decimal::from(integer) {
        return Err(format!("{label} must be a non-negative integer"));
    }
    Ok(integer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(input: Value) -> Value {
        calculate(input).expect("calculation should succeed")
    }

    /// OpenAI's function-calling validator rejects any tool whose schema
    /// top level is not a bare object: "schema must have type 'object'
    /// and not have 'oneOf'/'anyOf'/'allOf'/'enum'/'const'/'not' at the
    /// top level". This tool shipped with a top-level oneOf and broke
    /// every OpenAI run at iteration 1. Nested combinators stay allowed.
    #[test]
    fn parameters_schema_top_level_is_openai_compatible() {
        let schema = CalculatorTool::new().parameters_schema();
        assert_eq!(schema["type"], "object");
        for forbidden in ["oneOf", "anyOf", "allOf", "enum", "const", "not"] {
            assert!(
                schema.get(forbidden).is_none(),
                "top-level '{forbidden}' breaks OpenAI function calling"
            );
        }
    }

    fn result_string(input: Value) -> String {
        result(input)
            .get("result")
            .and_then(Value::as_str)
            .unwrap()
            .to_string()
    }

    #[test]
    fn expression_handles_precedence_parentheses_and_roots() {
        let value = result_string(serde_json::json!({
            "mode": "expression",
            "expression": "sqrt(144) + 3^2 * (2 + 1)"
        }));
        assert_eq!(value, "39");
    }

    #[test]
    fn expression_handles_negatives_decimals_square_cube_and_round() {
        let value = result_string(serde_json::json!({
            "mode": "expression",
            "expression": "round(abs(-1.25) + square(2) + cube(3), 2)"
        }));
        assert_eq!(value, "32.25");
    }

    #[test]
    fn expression_rejects_division_by_zero_and_invalid_syntax() {
        assert!(calculate(serde_json::json!({
            "mode": "expression",
            "expression": "1 / 0"
        }))
        .unwrap_err()
        .contains("division by zero"));
        assert!(calculate(serde_json::json!({
            "mode": "expression",
            "expression": "sqrt(4"
        }))
        .unwrap_err()
        .contains("expected ')'"));
    }

    /// Fractional exponents are the stub-period case: discounting half a
    /// year, or converting an annual rate to a monthly one. Whole
    /// exponents stay on the exact binary-exponentiation path.
    #[test]
    fn expression_discounts_a_fractional_period() {
        let half = result_string(serde_json::json!({
            "mode": "expression",
            "expression": "round(100 / (1 + 0.08)^0.5, 6)"
        }));
        assert_eq!(half, "96.225045");

        let monthly = result_string(serde_json::json!({
            "mode": "expression",
            "expression": "(1 + 0.12)^(1 / 12) - 1",
            "rounding": { "decimalPlaces": 8 }
        }));
        assert_eq!(monthly, "0.00948879");

        // A whole exponent is still exact, not an exp/ln approximation.
        assert_eq!(
            result_string(serde_json::json!({
                "mode": "expression",
                "expression": "1.1^2"
            })),
            "1.21"
        );
    }

    #[test]
    fn expression_rejects_a_fractional_power_of_a_negative_base() {
        assert!(calculate(serde_json::json!({
            "mode": "expression",
            "expression": "(0 - 8) ^ 0.5"
        }))
        .unwrap_err()
        .contains("positive base"));
    }

    /// Present value, future value, discounting and compounding were
    /// removed as finance operations: each is one exact expression, and
    /// the operation form checked nothing the expression does not.
    #[test]
    fn removed_finance_operations_are_rejected_not_silently_wrong() {
        for operation in ["pv", "fv", "discount", "compound", "xirr"] {
            let error = calculate(serde_json::json!({
                "mode": "finance",
                "operation": operation,
                "values": { "cashFlows": ["-100", "120"] }
            }))
            .unwrap_err();
            assert!(
                error.contains("unsupported finance operation") || error.contains("must be one of"),
                "{operation}: {error}"
            );
        }
    }

    #[test]
    fn npv_discounts_evenly_spaced_periods_in_exact_decimal() {
        assert_eq!(
            result_string(serde_json::json!({
                "mode": "finance",
                "operation": "npv",
                "values": {
                    "rate": "0.10",
                    "cashFlows": ["-100", "60", "60"],
                    "startPeriod": 0
                }
            })),
            "4.132231"
        );
    }

    /// Dates turn NPV into XNPV. The flows are one year and 18 months
    /// out, so the second one discounts over a fractional period.
    #[test]
    fn npv_with_dates_discounts_by_actual_days() {
        let value = result(serde_json::json!({
            "mode": "finance",
            "operation": "npv",
            "values": {
                "rate": "0.10",
                "cashFlows": [
                    { "date": "2020-01-01", "amount": "-1000" },
                    { "date": "2021-01-01", "amount": "600" },
                    { "date": "2021-07-01", "amount": "600" }
                ]
            }
        }));
        let total = value["result"].as_str().unwrap().parse::<f64>().unwrap();
        // 366 and 547 actual days: -1000 + 600/1.1^(366/365) + 600/1.1^(547/365)
        assert!((total - 65.4505).abs() < 0.001, "{total}");
        assert!(value["normalizedFormula"]
            .as_str()
            .unwrap()
            .contains("days / 365"));
    }

    #[test]
    fn npv_rejects_a_start_period_on_dated_flows() {
        assert!(calculate(serde_json::json!({
            "mode": "finance",
            "operation": "npv",
            "values": {
                "rate": "0.10",
                "startPeriod": 1,
                "cashFlows": [
                    { "date": "2020-01-01", "amount": "-1000" },
                    { "date": "2021-01-01", "amount": "1200" }
                ]
            }
        }))
        .unwrap_err()
        .contains("does not apply to dated cash flows"));
    }

    #[test]
    fn cash_flows_may_not_mix_bare_amounts_with_dated_ones() {
        assert!(calculate(serde_json::json!({
            "mode": "finance",
            "operation": "irr",
            "values": {
                "cashFlows": ["-1000", { "date": "2021-01-01", "amount": "1200" }]
            }
        }))
        .unwrap_err()
        .contains("not a mix"));
    }

    #[test]
    fn irr_solves_and_rejects_invalid_cash_flows() {
        let irr = result_string(serde_json::json!({
            "mode": "finance",
            "operation": "irr",
            "values": {
                "cashFlows": ["-1000", "400", "400", "400"],
                "tolerance": "0.0000001"
            }
        }));
        let parsed = irr.parse::<f64>().unwrap();
        assert!((parsed - 0.09701).abs() < 0.0001, "{parsed}");

        assert!(calculate(serde_json::json!({
            "mode": "finance",
            "operation": "irr",
            "values": { "cashFlows": ["100", "200"] }
        }))
        .unwrap_err()
        .contains("positive and one negative"));

        assert!(calculate(serde_json::json!({
            "mode": "finance",
            "operation": "irr",
            "values": { "cashFlows": ["-100", "230", "-132"] }
        }))
        .unwrap_err()
        .contains("exactly one sign change"));
    }

    #[test]
    fn irr_reports_non_convergence() {
        assert!(calculate(serde_json::json!({
            "mode": "finance",
            "operation": "irr",
            "values": {
                "cashFlows": ["-1000", "400", "400", "400"],
                "maxIterations": 1,
                "tolerance": "0.000000000001"
            }
        }))
        .unwrap_err()
        .contains("did not converge"));
    }

    /// The old `xirr` operation, now reached by giving `irr` dates. The
    /// expected value is Excel's XIRR for the same series.
    #[test]
    fn irr_with_dates_solves_unsorted_irregular_cash_flows() {
        let value = result(serde_json::json!({
            "mode": "finance",
            "operation": "irr",
            "values": {
                "cashFlows": [
                    { "date": "2021-06-30", "amount": "600" },
                    { "date": "2020-01-01", "amount": "-1000" },
                    { "date": "2021-12-31", "amount": "600" }
                ],
                "tolerance": "0.0000001"
            }
        }));
        let parsed = value["result"].as_str().unwrap().parse::<f64>().unwrap();
        assert!((parsed - 0.110161).abs() < 0.0001, "{parsed}");
        // The unit of the answer differs with and without dates, so it
        // has to be stated.
        let warnings = value["warnings"].as_array().unwrap();
        assert!(warnings
            .iter()
            .any(|w| w.as_str().unwrap().contains("annualised")));
    }

    /// Without dates the rate is per period, and saying so is the whole
    /// trap in folding the two operations together.
    #[test]
    fn undated_irr_reports_a_per_period_rate() {
        let value = result(serde_json::json!({
            "mode": "finance",
            "operation": "irr",
            "values": { "cashFlows": ["-1000", "400", "400", "400"] }
        }));
        let warnings = value["warnings"].as_array().unwrap();
        assert!(warnings
            .iter()
            .any(|w| w.as_str().unwrap().contains("per period, not annualised")));
    }

    #[test]
    fn dated_irr_rejects_invalid_dates_duplicates_and_same_sign_flows() {
        assert!(calculate(serde_json::json!({
            "mode": "finance",
            "operation": "irr",
            "values": {
                "cashFlows": [
                    { "date": "not-a-date", "amount": "-100" },
                    { "date": "2021-01-01", "amount": "120" }
                ]
            }
        }))
        .unwrap_err()
        .contains("YYYY-MM-DD"));

        assert!(calculate(serde_json::json!({
            "mode": "finance",
            "operation": "irr",
            "values": {
                "cashFlows": [
                    { "date": "2021-01-01", "amount": "-100" },
                    { "date": "2021-01-01", "amount": "120" }
                ]
            }
        }))
        .unwrap_err()
        .contains("duplicate"));

        assert!(calculate(serde_json::json!({
            "mode": "finance",
            "operation": "irr",
            "values": {
                "cashFlows": [
                    { "date": "2021-01-01", "amount": "-100" },
                    { "date": "2021-01-02", "amount": "-10" }
                ]
            }
        }))
        .unwrap_err()
        .contains("positive and one negative"));
    }

    #[tokio::test]
    async fn tool_returns_pretty_json_result() {
        let tool = CalculatorTool::new();
        let output = tool
            .execute(serde_json::json!({
                "mode": "finance",
                "operation": "npv",
                "values": { "rate": "0.10", "cashFlows": ["-100", "60", "60"] }
            }))
            .await;
        assert!(output.success);
        let parsed: Value = serde_json::from_str(output.output.as_ref().unwrap()).unwrap();
        assert_eq!(parsed["result"], "4.132231");
        assert_eq!(tool.category(), ToolCategory::Read);
    }

    #[test]
    fn named_expression_batch_calculates_related_values_in_one_call() {
        let output = calculate(serde_json::json!({
            "mode": "expression",
            "calculations": {
                "10Years": "1.05^10 / 1.04^10",
                "20Years": "1.05^20 / 1.04^20"
            }
        }))
        .unwrap();

        assert_eq!(output["results"]["10Years"]["result"], "1.100423");
        assert_eq!(output["results"]["20Years"]["result"], "1.21093");
        assert_eq!(
            output["results"]["10Years"]["normalizedFormula"],
            "1.05^10 / 1.04^10"
        );
        assert_eq!(output["warnings"], serde_json::json!([]));
    }

    #[test]
    fn named_expression_batch_is_bounded_and_validated() {
        assert!(calculate(serde_json::json!({
            "mode": "expression",
            "calculations": {}
        }))
        .unwrap_err()
        .contains("at least one"));

        assert!(calculate(serde_json::json!({
            "mode": "expression",
            "calculations": { "bad": 42 }
        }))
        .unwrap_err()
        .contains("must be a string"));

        let expressions = (0..=MAX_CALCULATIONS_PER_CALL)
            .map(|index| (format!("value{index}"), Value::String("1 + 1".to_string())))
            .collect::<serde_json::Map<_, _>>();
        assert!(calculate(serde_json::json!({
            "mode": "expression",
            "calculations": expressions
        }))
        .unwrap_err()
        .contains("maximum"));
    }

    #[test]
    fn canonical_finance_contract_returns_the_standard_results_envelope() {
        let output = calculate(serde_json::json!({
            "mode": "finance",
            "operation": "npv",
            "arguments": { "rate": 0.10, "cashFlows": [-100, 60, 60] }
        }))
        .unwrap();

        assert_eq!(output["results"]["npv"]["result"], "4.132231");
        assert_eq!(output["result"], "4.132231");
        assert_eq!(output["warnings"], serde_json::json!([]));
    }

    #[test]
    fn legacy_input_aliases_remain_compatible_and_warn() {
        let expression = calculate(serde_json::json!({
            "mode": "expression", "expression": "2 + 2"
        }))
        .unwrap();
        assert_eq!(expression["result"], "4");
        assert!(expression["warnings"][0]
            .as_str()
            .unwrap()
            .contains("Deprecated input 'expression'"));

        let finance = calculate(serde_json::json!({
            "mode": "finance", "operation": "npv",
            "values": { "rate": 0.10, "cashFlows": [-100, 60, 60] }
        }))
        .unwrap();
        assert_eq!(finance["results"]["npv"]["result"], "4.132231");
        assert!(finance["warnings"][0]
            .as_str()
            .unwrap()
            .contains("Deprecated input 'values'"));
    }
}
