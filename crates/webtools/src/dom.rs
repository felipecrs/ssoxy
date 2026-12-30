//! Small helpers the extractors share: text, money and counts as sites write them.
use dom_query::{NodeRef, Selection};
use std::collections::BTreeMap;

/// The element's text with runs of whitespace (non-breaking spaces too) collapsed to one space.
pub fn text(node: &NodeRef) -> String {
    squash(&shown(node).concat())
}

/// The element's text nodes joined by spaces, so words in separate blocks stay apart:
/// `<div>18 de dez.</div><div>Chega antes</div>` is "18 de dez. Chega antes", not "dez.Chega".
pub fn words(node: &NodeRef) -> String {
    squash(&shown(node).join(" "))
}

/// The element's text nodes, without those of a script or style inside it: a
/// script's data next to "Em estoque" is no part of what the page shows.
fn shown(node: &NodeRef) -> Vec<String> {
    let hidden = |n: &NodeRef| {
        n.parent().is_some_and(|p| {
            p.id != node.id
                && matches!(
                    p.node_name().as_deref(),
                    Some("script" | "style" | "noscript")
                )
        })
    };
    (node.descendants_it())
        .filter(|n| n.is_text() && !hidden(n))
        .map(|n| n.text().to_string())
        .collect()
}

pub fn squash(s: &str) -> String {
    s.split(|c: char| c.is_whitespace() || c == '\u{a0}')
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The text of the first element under `node` that matches `sel` and has any.
pub fn first_text(node: &NodeRef, sel: &str) -> Option<String> {
    let s = Selection::from(*node).try_select(sel)?;
    s.nodes().iter().map(text).find(|t| !t.is_empty())
}

/// The nearest ancestor of `node`, itself included, that matches `sel`.
pub fn closest<'a>(node: &NodeRef<'a>, sel: &str) -> Option<NodeRef<'a>> {
    if node.is(sel) {
        return Some(*node);
    }
    node.ancestors_it(None)
        .find(|a| a.is_element() && a.is(sel))
}

/// How a site writes numbers, from its definition: its prices' currency and decimal separator,
/// and the suffixes it writes counts with.
#[derive(Clone, Copy, Debug, Default)]
pub struct Style<'a> {
    /// The ISO code of the site's prices, such as `ARS`, when the text alone can't say (`$`).
    pub currency: Option<&'a str>,
    /// `,` or `.`: the separator before the decimals. Without it, a lone separator followed by
    /// exactly three digits groups thousands (`1.274`, `1,274`), and any other marks the decimals.
    pub decimal: Option<char>,
    /// ` ` when the site groups thousands with a space (`1 099,00 €`, a no-break or narrow space
    /// too), `'` with an apostrophe (`CHF 1'099.00`, a typographic `’` too). Without it, a space
    /// ends a number: in `PS5 499,99 €` or `R$ 305 100 vendidos`, the numbers around a price are
    /// not its thousands.
    pub thousands: Option<char>,
    /// Count suffixes and what they multiply by: with `{"mil": 1000}`, `5,9 mil` is 5,900.
    pub units: Option<&'a BTreeMap<String, u64>>,
    /// What the site's ratings are out of; 5 without it.
    pub rating_max: Option<f64>,
}

/// An amount of money as a page shows it: `R$ 1.274,15`, `R$200,8`, `US $12.34`, `€ 9,99`,
/// and on a site that groups thousands with a space, `1 099,00 €`. Returns the amount and its
/// ISO currency code: the site's, else the one the sign of that amount names (`$` alone could
/// be any dollar or peso, so it names none).
pub fn money(s: &str, how: Style) -> Option<(f64, Option<String>)> {
    let mut s = squash(s);
    if how.thousands == Some('\'') {
        s = s.replace('\u{2019}', "'");
    }
    let (start, named) = amount(&s, how)?;
    let currency = how.currency.or(named).map(str::to_owned);
    let num = s[start..start + number_len(&s[start..], how)].replace([' ', '\''], "");
    let num = num.trim_end_matches(['.', ',']);
    let decimal = how.decimal.or_else(|| {
        let last = num.rfind(['.', ','])?;
        let sep = num[last..].chars().next()?;
        let lone = num.matches(['.', ',']).count() == 1;
        // `1.274` and `1,274` group thousands; `12.34`, `200,8` and `1.274,15` end in decimals.
        (!(lone && num.len() - last - 1 == 3)).then_some(sep)
    });
    let plain: String = num
        .chars()
        .filter_map(|c| match c {
            '0'..='9' => Some(c),
            c if Some(c) == decimal => Some('.'),
            _ => None,
        })
        .collect();
    plain.parse().ok().map(|v| (v, currency))
}

/// Currency signs, longest first where one holds another, and the ISO code each names.
const SIGNS: [(&str, Option<&str>); 6] = [
    ("R$", Some("BRL")),
    ("US$", Some("USD")),
    ("US $", Some("USD")),
    ("€", Some("EUR")),
    ("£", Some("GBP")),
    ("$", None),
];

/// Whether `s` starts with a group of three digits that ends there: `099` in `099,00`, `1 099 €`
/// or `1 099€`.
fn group(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3
        && b[..3].iter().all(u8::is_ascii_digit)
        && !b.get(3).is_some_and(u8::is_ascii_digit)
}

/// The site's thousands separator, as the byte it is after [`squash`] (` ` or `'`).
fn thousands(how: Style) -> Option<u8> {
    how.thousands
        .filter(|c| matches!(c, ' ' | '\''))
        .map(|c| c as u8)
}

/// How long the number at the start of `s` is: digits, `.` and `,`, and on a site that groups
/// thousands with a space or `'`, that separator between one to three digits and a [`group`]
/// (`1 099,00`, after [`squash`] made a no-break space one) until a separator comes.
fn number_len(s: &str, how: Style) -> usize {
    let sep = thousands(how);
    let b = s.as_bytes();
    // Digits since the start or the last space, and whether a separator came.
    let (mut i, mut run, mut separated) = (0, 0, false);
    while i < b.len() {
        match b[i] {
            b'0'..=b'9' => run += 1,
            b'.' | b',' => separated = true,
            c if Some(c) == sep && !separated && (1..=3).contains(&run) && group(&s[i + 1..]) => {
                run = 0
            }
            _ => break,
        }
        i += 1;
    }
    i
}

/// Where the number that ends at `end` of `s` starts, read back as [`number_len`] reads it
/// forward.
fn number_start(s: &str, end: usize, how: Style) -> usize {
    let b = s.as_bytes();
    let mut i = end;
    while i > 0 && matches!(b[i - 1], b'0'..=b'9' | b'.' | b',') {
        i -= 1;
    }
    while i > 1 && Some(b[i - 1]) == thousands(how) && group(&s[i..]) {
        let head = &s[..i - 1];
        let lead = head.len() - head.trim_end_matches(|c: char| c.is_ascii_digit()).len();
        if !(1..=3).contains(&lead) {
            break;
        }
        i -= 1 + lead;
        if lead < 3 {
            break;
        }
    }
    i + s[i..end].len() - s[i..end].trim_start_matches(['.', ',']).len()
}

/// Whether the number `n` ends in cents: its decimal separator (the site's, else the last `.` or
/// `,`) and exactly two digits.
fn cents(n: &str, how: Style) -> bool {
    let n = n.trim_end_matches(['.', ',']);
    let at = match how.decimal {
        Some(d) => n.rfind(d),
        None => n.rfind(['.', ',']),
    };
    at.is_some_and(|at| n.len() - at - 1 == 2)
}

/// Where the amount in `s` starts, and the currency its sign names. Each sign, first to last,
/// takes the number right after it (`R$ 206,99`), else the one right before it (`9,99 €`).
///
/// A label writes its signs after their numbers when some sign has a number before it and none
/// after. A sign skips the number after it when that is the next sign's: the next sign has no
/// number after it (`29 € 4,99 € Versand`), or the label writes its signs after their numbers
/// (`199 € 249,99 € 4,99 € Versand`). With numbers on both sides, the one in cents wins when
/// the other isn't: the one after (`Kit 2 € 9,99`), or the one before when the label goes on
/// after the other, as after a quantity (`4,99 € 100 g`, `9,99 € 3-Pack`). Otherwise a label
/// that writes its signs after their numbers takes the one before (`2,49 € 1 kg = 4,98 €`).
///
/// So the first amount wins: `R$ 199,90 R$ 149,90` reads 199,90, and a site's `matches` picks
/// another. A product label such as `Air Fryer 3,6L. R$ 206,99` holds other numbers before the
/// price. Without a sign, the first number; with signs but no number at any (a label cut
/// short), none.
fn amount<'a>(s: &str, how: Style<'a>) -> Option<(usize, Option<&'a str>)> {
    let mut found: Vec<(usize, usize, Option<&str>)> = (SIGNS.into_iter())
        .chain(how.currency.map(|c| (c, Some(c))))
        .flat_map(|(m, iso)| s.match_indices(m).map(move |(i, _)| (i, i + m.len(), iso)))
        .collect();
    found.sort_by_key(|&(i, end, _)| (i, std::cmp::Reverse(end)));
    // `$` inside `R$` is not a sign of its own.
    let mut signs: Vec<(usize, usize, Option<&str>)> = Vec::new();
    for f in found {
        if signs.last().is_none_or(|l| f.0 >= l.1) {
            signs.push(f);
        }
    }
    let digit = |c: char| c.is_ascii_digit();
    if signs.is_empty() {
        return Some((s.find(digit)?, None));
    }
    // The number right after the sign ending at `end`: where it starts and ends. Not a
    // percentage (`0 % Finanzierung`).
    let after = |end: usize| {
        let a = s[end..].trim_start();
        let (at, len) = (s.len() - a.len(), number_len(a, how));
        let percent = a[len..].trim_start().starts_with('%');
        (a.starts_with(digit) && !percent).then_some((at, at + len))
    };
    // Where the number right before the sign at `i` starts.
    let before = |i: usize| {
        let b = s[..i].trim_end();
        b.ends_with(digit).then(|| number_start(s, b.len(), how))
    };
    let in_cents = |at: usize| cents(&s[at..at + number_len(&s[at..], how)], how);
    let suffix = (signs.iter()).any(|&(i, end, _)| before(i).is_some() && after(end).is_none());
    signs.iter().find_map(|&(i, end, iso)| {
        // The number after the sign, unless the next sign ends it and has none after it, or
        // the label writes its signs after their numbers.
        let own = after(end).filter(|&(_, to)| {
            let next = s.len() - s[to..].trim_start().len();
            !(signs.iter()).any(|&(j, e, _)| j == next && (suffix || after(e).is_none()))
        });
        // The label goes on after the number ending at `to`: `100 g`, `3-Pack`, `100+`.
        let quantity = |to: usize| !s[to..].trim().is_empty();
        let start = match (before(i), own) {
            (Some(b), Some((at, _))) if in_cents(at) && !in_cents(b) => Some(at),
            (Some(b), Some((at, to))) if in_cents(b) && !in_cents(at) && quantity(to) => Some(b),
            (Some(b), Some(_)) if suffix => Some(b),
            (_, Some((at, _))) => Some(at),
            (b, None) => b,
        };
        start.map(|start| (start, iso))
    })
}

/// A count as stores write it: `5.546`, `(123)`, and with the site's `units`, `40K+`, `5,9 mil`
/// or `+10mil vendidos`. The lower bound, as a whole number.
pub fn count(s: &str, how: Style) -> Option<u64> {
    let s = squash(s).to_lowercase();
    let start = s.find(|c: char| c.is_ascii_digit())?;
    let num: String = s[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == ',')
        .collect();
    let rest = s[start + num.len()..].trim_start();
    // The longest suffix that ends a word: `mil` before `mi`, and `mi` not in `minutos`.
    let factor = how
        .units
        .into_iter()
        .flatten()
        .filter(|(unit, _)| {
            let unit = unit.to_lowercase();
            rest.strip_prefix(unit.as_str())
                .is_some_and(|after| !after.starts_with(char::is_alphabetic))
        })
        .max_by_key(|(unit, _)| unit.len())
        .map_or(1, |(_, f)| *f);
    let value: f64 = if factor > 1 {
        num.replace(',', ".").parse().ok()?
    } else {
        num.replace(['.', ','], "").parse().ok()?
    };
    Some((value * factor as f64).round() as u64)
}

/// A rating, out of five: `4,8`, `4.5 de 5 estrelas`, `Avaliação: 4,8 de 5`, to two decimals, as
/// data written from a 32-bit float (`4.900000095367432`) means. A site that rates out of `max`
/// (`Com nota 8,2` out of 10) is scaled to five. 0 is no rating yet.
pub fn rating(s: &str, max: Option<f64>) -> Option<f64> {
    let max = max.unwrap_or(5.0);
    (number(s).filter(|r| *r > 0.0 && *r <= max)).map(|r| (r * 5.0 / max * 100.0).round() / 100.0)
}

/// The first decimal number in `s`, with a comma or a dot before the decimals: `2% de Cashback`
/// is 2, `1,5%` is 1.5, `0,50 pt(s)` is 0.5.
pub fn number(s: &str) -> Option<f64> {
    let start = s.find(|c: char| c.is_ascii_digit())?;
    let num: String = s[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == ',')
        .collect();
    num.trim_end_matches(['.', ','])
        .replace(',', ".")
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Price labels as stores write them, and the amount a shopper reads in each: on a site
    /// that doesn't group thousands with a space (the default), and on one that does.
    const LABELS: &[(&str, Option<f64>, Option<f64>)] = &[
        ("R$ 1.274,15", Some(1274.15), Some(1274.15)),
        ("R$200,8", Some(200.8), Some(200.8)),
        ("R$\u{a0}273,60 agora", Some(273.6), Some(273.6)),
        ("R$ 1.274", Some(1274.0), Some(1274.0)),
        ("R$ 305", Some(305.0), Some(305.0)),
        ("US $1,274.15", Some(1274.15), Some(1274.15)),
        ("1,274.50", Some(1274.5), Some(1274.5)),
        ("$12.34", Some(12.34), Some(12.34)),
        ("€ 9,99", Some(9.99), Some(9.99)),
        ("grátis", None, None),
        ("US$ 10 (R$ 50)", Some(10.0), Some(10.0)),
        // The number at the currency, not one in the product's name before it.
        (
            "Fritadeira Air Fryer Mondial 3,6L. R$\u{a0}206,99 agora. 6 parcelas de R$\u{a0}38,34.",
            Some(206.99),
            Some(206.99),
        ),
        (
            "Air Fryer 3,5L. R$ 202,39 agora",
            Some(202.39),
            Some(202.39),
        ),
        ("Kit 2 un. 9,99 €", Some(9.99), Some(9.99)),
        ("Kit 2 R$ 9,99", Some(9.99), Some(9.99)),
        ("Kit 3 un. R$ 29,90", Some(29.9), Some(29.9)),
        ("Kit 2 99,00 €", Some(99.0), Some(99.0)),
        ("3 x 100,00 €", Some(100.0), Some(100.0)),
        ("12x de R$ 91,66", Some(91.66), Some(91.66)),
        ("R$ 1.099,90 à vista", Some(1099.9), Some(1099.9)),
        ("R$ 10,00/kg", Some(10.0), Some(10.0)),
        ("$19.99 Save 5$", Some(19.99), Some(19.99)),
        // A label cut just after its sign has no price, not the capacity in its name.
        ("Fritadeira Air Fryer Mondial 3,6L. R$", None, None),
        // The first amount wins, whatever follows it.
        ("R$ 1.099,90 R$ 91,66 em 12x", Some(1099.9), Some(1099.9)),
        ("R$ 29,90 R$ 10,00/kg", Some(29.9), Some(29.9)),
        ("$19.99 $24.99", Some(19.99), Some(19.99)),
        ("2,49 € 1 kg = 4,98 €", Some(2.49), Some(2.49)),
        ("4,99 € 100 g (4,99 € / 100 g)", Some(4.99), Some(4.99)),
        ("12,99 € 3 für 30,00 €", Some(12.99), Some(12.99)),
        ("9,99 € 12,99 €", Some(9.99), Some(9.99)),
        ("9,99 € statt 12,99 €", Some(9.99), Some(9.99)),
        ("€ 9,99 statt 12,99 €", Some(9.99), Some(9.99)),
        // Limit: the old price comes first here; a site's `matches` picks the other.
        ("UVP 12,99 € 9,99 €", Some(12.99), Some(12.99)),
        ("R$ 199,90 R$ 149,90", Some(199.9), Some(199.9)),
        ("De R$ 199,90 por R$ 149,90", Some(199.9), Some(199.9)),
        // Numbers on both sides of a sign: the one in cents.
        ("4,99 € 100 g", Some(4.99), Some(4.99)),
        ("9,99 € 3 Stück", Some(9.99), Some(9.99)),
        ("29,99 € 4,5 von 5 Sternen", Some(29.99), Some(29.99)),
        ("49,90 € 100 verkauft", Some(49.9), Some(49.9)),
        ("1,29 € 1 l", Some(1.29), Some(1.29)),
        ("Kit 2 € 9,99 (4,99 €/Stück)", Some(9.99), Some(9.99)),
        // Not the next sign's amount, nor a price before the sign when the number after it is
        // no quantity.
        ("29 € 4,99 € Versand", Some(29.0), Some(29.0)),
        ("5 € 1,25 €/100 g", Some(5.0), Some(5.0)),
        ("19 € 2,49 €/kg", Some(19.0), Some(19.0)),
        ("199 € 9,99 € Versand", Some(199.0), Some(199.0)),
        ("199 € 4,50 € Versand", Some(199.0), Some(199.0)),
        ("ab 49 € 12,99 €/Monat", Some(49.0), Some(49.0)),
        ("4,75 R$ 305", Some(305.0), Some(305.0)),
        ("199 € 249,99 € 4,99 € Versand", Some(199.0), Some(199.0)),
        ("49,90 € 100+ verkauft", Some(49.9), Some(49.9)),
        ("24,99 € 1.000+ verkauft", Some(24.99), Some(24.99)),
        ("9,99 € 3-Pack", Some(9.99), Some(9.99)),
        ("29,99 € 4,5/5 Sterne", Some(29.99), Some(29.99)),
        ("9,99 € 4,5 4,5 von 5 Sternen", Some(9.99), Some(9.99)),
        // A percentage after the sign is no amount.
        ("1.299 € 0 % Finanzierung", Some(1299.0), Some(1299.0)),
        ("49,99 € 20% Rabatt", Some(49.99), Some(49.99)),
        // Limit: the label goes on after 305, as after a quantity.
        ("4,75 R$ 305 à vista", Some(4.75), Some(4.75)),
        // Limit: a count after the sign reads as `4,75 R$ 305` does. Only the currency's habit
        // tells them apart (`R$` comes first, `€` either way), which ssoxy doesn't keep.
        ("29,99 € 2", Some(2.0), Some(2.0)),
        // Limit: cents on both sides, or on neither, leave the number after the sign.
        ("7,99 € 0,75 l", Some(0.75), Some(0.75)),
        ("1,49 € 0,33 l", Some(0.33), Some(0.33)),
        ("199 € 4,5 von 5 Sternen", Some(4.5), Some(4.5)),
        ("49 € 12 Monate", Some(12.0), Some(12.0)),
        // Limit: a sign between euros and cents.
        ("29€99", Some(99.0), Some(99.0)),
        // A space joins thousands only where the site says so. Where it does, it also joins a
        // number before the price, as the shopper reading `2 199,00 €` there would (limit).
        ("R$ 49,90 100 vendidos", Some(49.9), Some(49.9)),
        ("R$ 305 100 vendidos", Some(305.0), Some(305_100.0)),
        ("R$ 305 200", Some(305.0), Some(305_200.0)),
        ("$19 100+ bought", Some(19.0), Some(19_100.0)),
        ("$25 150", Some(25.0), Some(25_150.0)),
        ("$499 128 · Free shipping", Some(499.0), Some(499_128.0)),
        ("PS5 499,99 €", Some(499.99), Some(5499.99)),
        ("PlayStation 5 499,99 €", Some(499.99), Some(5499.99)),
        ("Nintendo Switch 2 469,99 €", Some(469.99), Some(2469.99)),
        ("Kit 2 199,00 €", Some(199.0), Some(2199.0)),
        ("Pack 3 100,00 €", Some(100.0), Some(3100.0)),
        ("iPhone 15 799,00 €", Some(799.0), Some(15_799.0)),
        ("iPhone 16 949,00 €", Some(949.0), Some(16_949.0)),
        ("TV 43 399,00 €", Some(399.0), Some(43_399.0)),
        // And by default, a price grouped by a space reads only its last group (limit).
        ("1 099 €", Some(99.0), Some(1099.0)),
        ("1 099€", Some(99.0), Some(1099.0)),
        ("(1 099,00 €)", Some(99.0), Some(1099.0)),
        ("1\u{a0}099,00 €", Some(99.0), Some(1099.0)),
        ("1\u{202f}099,00 €", Some(99.0), Some(1099.0)),
        ("€ 12 345 678,50", Some(12.0), Some(12_345_678.5)),
        ("€ 12\u{a0}345\u{a0}678,50", Some(12.0), Some(12_345_678.5)),
        // No sign it knows: the first number, so by default its first group (limit).
        ("1 099 EUR", Some(1.0), Some(1099.0)),
        ("ab 1 099 EUR", Some(1.0), Some(1099.0)),
        ("1 099 kr", Some(1.0), Some(1099.0)),
        ("12 990 Kč", Some(12.0), Some(12_990.0)),
        ("1 099 zł", Some(1.0), Some(1099.0)),
    ];

    #[test]
    fn reads_swiss_thousands_where_the_site_says_so() {
        let chf = Style {
            currency: Some("CHF"),
            thousands: Some('\''),
            ..Style::default()
        };
        let read = |s| money(s, chf).map(|(v, _)| v);
        assert_eq!(read("CHF 1'099.00"), Some(1099.0));
        assert_eq!(read("CHF 1\u{2019}099.–"), Some(1099.0));
        assert_eq!(read("CHF 12'345'678.50"), Some(12_345_678.5));
        assert_eq!(read("1'099.00 CHF"), Some(1099.0));
        // A space still ends a number there.
        assert_eq!(read("CHF 305 100 verkauft"), Some(305.0));
        assert_eq!(
            money("CHF 1'099.00", Style::default()).map(|(v, _)| v),
            Some(1.0)
        );
    }

    #[test]
    fn labels_read_as_shoppers_would() {
        let spaced = Style {
            thousands: Some(' '),
            ..Style::default()
        };
        let wrong: Vec<String> = (LABELS.iter())
            .flat_map(|&(label, plain, grouped)| {
                [(Style::default(), plain), (spaced, grouped)]
                    .into_iter()
                    .filter_map(move |(how, want)| {
                        let got = money(label, how).map(|(v, _)| v);
                        (got != want).then(|| {
                            let mode = if how.thousands.is_some() {
                                "spaced"
                            } else {
                                "default"
                            };
                            format!("{label:?} ({mode}): {got:?}, not {want:?}")
                        })
                    })
            })
            .collect();
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn names_the_currency_of_the_amount_read() {
        let m = |s| money(s, Style::default()).and_then(|(_, c)| c);
        assert_eq!(m("R$ 1.274,15").as_deref(), Some("BRL"));
        assert_eq!(m("US $1,274.15").as_deref(), Some("USD"));
        assert_eq!(m("€ 9,99").as_deref(), Some("EUR"));
        assert_eq!(m("$12.34"), None);
        // The sign of the amount read, not the first in the text.
        assert_eq!(m("US$ 10 (R$ 50)").as_deref(), Some("USD"));
        // The site's own currency and separator.
        let ars = Style {
            currency: Some("ARS"),
            decimal: Some(','),
            ..Style::default()
        };
        assert_eq!(money("$ 1.274", ars), Some((1274.0, Some("ARS".into()))));
        assert_eq!(money("$ 1.274,5", ars), Some((1274.5, Some("ARS".into()))));
        assert_eq!(
            money("3 un. ARS 1.500", ars),
            Some((1500.0, Some("ARS".into())))
        );
        let usd = Style {
            currency: Some("USD"),
            decimal: Some('.'),
            ..Style::default()
        };
        assert_eq!(money("1,274.50", usd), Some((1274.5, Some("USD".into()))));
        assert_eq!(money("$ 1.274", Style::default()), Some((1274.0, None)));
    }

    #[test]
    fn reads_counts_as_stores_write_them() {
        let units: BTreeMap<String, u64> = [
            ("k".into(), 1_000),
            ("mil".into(), 1_000),
            ("mi".into(), 1_000_000),
        ]
        .into();
        let how = Style {
            units: Some(&units),
            ..Style::default()
        };
        let count = |s| count(s, how);
        assert_eq!(count("40K+ vendido(s)"), Some(40_000));
        assert_eq!(count("(5,9\u{a0}mil)"), Some(5_900));
        assert_eq!(count("1,2 mi de vendas"), Some(1_200_000));
        assert_eq!(count("5.546 classificações"), Some(5_546));
        assert_eq!(count("+10mil vendidos"), Some(10_000));
        assert_eq!(count("Mais de 50 compras no mês passado"), Some(50));
        assert_eq!(count("3 minutos"), Some(3));
        assert_eq!(count("(123)"), Some(123));
        assert_eq!(count("vendido"), None);
        // Without units, a suffix is only text.
        assert_eq!(super::count("40K+", Style::default()), Some(40));
    }

    #[test]
    fn reads_ratings() {
        let rating = |s| rating(s, None);
        assert_eq!(rating("4,7 de 5 estrelas"), Some(4.7));
        assert_eq!(rating("4.8"), Some(4.8));
        assert_eq!(rating("Avaliação: 4,8 de 5"), Some(4.8));
        assert_eq!(rating("12"), None);
        assert_eq!(super::rating("Com nota 8,2", Some(10.0)), Some(4.1));
        assert_eq!(super::rating("11", Some(10.0)), None);
        // A float32 as some stores' data has it, and 0 for no rating at all.
        assert_eq!(rating("4.900000095367432"), Some(4.9));
        assert_eq!(rating("0"), None);
    }
}
