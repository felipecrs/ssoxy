//! Small helpers the extractors share: text, money and counts as sites write them.
use dom_query::{NodeRef, Selection};
use std::collections::BTreeMap;

/// The element's text with runs of whitespace (non-breaking spaces too) collapsed to one space.
pub fn text(node: &NodeRef) -> String {
    squash(&node.text())
}

/// The element's text nodes joined by spaces, so words in separate blocks stay apart:
/// `<div>18 de dez.</div><div>Chega antes</div>` is "18 de dez. Chega antes", not "dez.Chega".
pub fn words(node: &NodeRef) -> String {
    let parts: Vec<String> = node
        .descendants_it()
        .filter(|n| n.is_text())
        .map(|n| n.text().to_string())
        .collect();
    squash(&parts.join(" "))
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
    /// Count suffixes and what they multiply by: with `{"mil": 1000}`, `5,9 mil` is 5,900.
    pub units: Option<&'a BTreeMap<String, u64>>,
}

/// An amount of money as a page shows it: `R$ 1.274,15`, `R$200,8`, `US $12.34`, `€ 9,99`,
/// `1 099,00 €`. Returns the amount and its ISO currency code: the site's, else the one the sign
/// of that amount names (`$` alone could be any dollar or peso, so it names none).
pub fn money(s: &str, how: Style) -> Option<(f64, Option<String>)> {
    let s = squash(s);
    let (start, named) = amount(&s, how.currency)?;
    let currency = how.currency.or(named).map(str::to_owned);
    let num = s[start..start + number_len(&s[start..])].replace(' ', "");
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

/// Whether `s` starts with a group of three digits that ends a number there: `099` in
/// `099,00`, `1 099 €` or `1 099`, not `100` in `100+` or `100 vendidos`.
fn group(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3
        && b[..3].iter().all(u8::is_ascii_digit)
        && match b.get(3) {
            None | Some(b'.' | b',') => true,
            Some(b' ') => !b.get(4).is_some_and(u8::is_ascii_alphabetic),
            Some(_) => false,
        }
}

/// How long the number at the start of `s` is: digits, `.` and `,`, and before any of those, a
/// space between one to three digits and a [`group`] (`1 099,00`, after [`squash`] made a
/// no-break space one). `49,90 100 vendidos` is `49,90`.
fn number_len(s: &str) -> usize {
    let b = s.as_bytes();
    // Digits since the start or the last space, and whether a separator came.
    let (mut i, mut run, mut separated) = (0, 0, false);
    while i < b.len() {
        match b[i] {
            b'0'..=b'9' => run += 1,
            b'.' | b',' => separated = true,
            b' ' if !separated && (1..=3).contains(&run) && group(&s[i + 1..]) => run = 0,
            _ => break,
        }
        i += 1;
    }
    i
}

/// Where the number that ends at `end` of `s` starts, read back as [`number_len`] reads it
/// forward. The digits before a space join only when they don't end a word (`PS5 499,99`).
fn number_start(s: &str, end: usize) -> usize {
    let b = s.as_bytes();
    let mut i = end;
    while i > 0 && matches!(b[i - 1], b'0'..=b'9' | b'.' | b',') {
        i -= 1;
    }
    while i > 1 && b[i - 1] == b' ' && group(&s[i..]) {
        let head = &s[..i - 1];
        let lead = head.len() - head.trim_end_matches(|c: char| c.is_ascii_digit()).len();
        let j = i - 1 - lead;
        let glued = j > 0
            && (b[j - 1].is_ascii_alphanumeric()
                || !b[j - 1].is_ascii()
                || b".,".contains(&b[j - 1]));
        if !(1..=3).contains(&lead) || glued {
            break;
        }
        i = j;
        if lead < 3 {
            break;
        }
    }
    i + s[i..end].len() - s[i..end].trim_start_matches(['.', ',']).len()
}

/// Where the amount in `s` starts, and the currency its sign names. Each sign, first to last,
/// takes the number right after it (`R$ 206,99`), else the one right before it (`9,99 €`). A
/// label that writes its signs after their numbers (some sign has a number before it and none
/// after) takes the one before (`2,49 € 1 kg = 4,98 €`), and a sign skips the number after it
/// when that is the next sign's (`€ 12,99 € statt`). So the first amount wins: `R$ 199,90 R$
/// 149,90` reads 199,90, and a site's `matches` picks another. A product label such as
/// `Air Fryer 3,6L. R$ 206,99` holds other numbers before the price. Without a sign, the first
/// number; with signs but no number at any (a label cut short), none.
fn amount<'a>(s: &str, code: Option<&'a str>) -> Option<(usize, Option<&'a str>)> {
    let mut found: Vec<(usize, usize, Option<&str>)> = (SIGNS.into_iter())
        .chain(code.map(|c| (c, Some(c))))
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
    // The number right after the sign ending at `end`: where it starts and ends.
    let after = |end: usize| {
        let a = s[end..].trim_start();
        let at = s.len() - a.len();
        a.starts_with(digit).then(|| (at, at + number_len(a)))
    };
    // Where the number right before the sign at `i` starts.
    let before = |i: usize| {
        let b = s[..i].trim_end();
        b.ends_with(digit).then(|| number_start(s, b.len()))
    };
    let suffix = (signs.iter()).any(|&(i, end, _)| before(i).is_some() && after(end).is_none());
    signs.iter().find_map(|&(i, end, iso)| {
        let start = match (before(i), after(end)) {
            (Some(b), Some(_)) if suffix => Some(b),
            (b, Some((at, to))) => {
                let next = s.len() - s[to..].trim_start().len();
                let theirs = (signs.iter()).any(|&(j, e, _)| j == next && after(e).is_none());
                if theirs { b } else { Some(at) }
            }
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

/// A rating out of five: `4,8`, `4.5 de 5 estrelas`, `Avaliação: 4,8 de 5`.
pub fn rating(s: &str) -> Option<f64> {
    number(s).filter(|r| (0.0..=5.0).contains(r))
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

    #[test]
    fn reads_money_as_stores_write_it() {
        let m = |s| money(s, Style::default());
        let brl = |v: f64| Some((v, Some("BRL".to_owned())));
        assert_eq!(m("R$ 1.274,15"), brl(1274.15));
        assert_eq!(m("R$200,8"), brl(200.8));
        assert_eq!(m("R$\u{a0}273,60 agora"), brl(273.6));
        assert_eq!(m("R$ 1.274"), brl(1274.0));
        assert_eq!(m("R$ 305"), brl(305.0));
        assert_eq!(m("US $1,274.15"), Some((1274.15, Some("USD".into()))));
        assert_eq!(m("$12.34"), Some((12.34, None)));
        assert_eq!(m("€ 9,99"), Some((9.99, Some("EUR".into()))));
        assert_eq!(m("grátis"), None);
        // The number at the currency, not one in the product's name before it.
        let label =
            "Fritadeira Air Fryer Mondial 3,6L. R$\u{a0}206,99 agora. 6 parcelas de R$\u{a0}38,34.";
        assert_eq!(m(label), brl(206.99));
        assert_eq!(m("Air Fryer 3,5L. R$ 202,39 agora"), brl(202.39));
        let eur = |v: f64| Some((v, Some("EUR".to_owned())));
        assert_eq!(m("Kit 2 un. 9,99 €"), eur(9.99));
        assert_eq!(m("9,99 € 12,99 €"), eur(9.99));
        assert_eq!(m("9,99 € statt 12,99 €"), eur(9.99));
        assert_eq!(m("Kit 2 R$ 9,99"), brl(9.99));
        assert_eq!(m("€ 9,99 statt 12,99 €"), eur(9.99));
        // The same shape as `9,99 € 12,99 €`: the first amount, as a site's `matches` may not want.
        assert_eq!(m("UVP 12,99 € 9,99 €"), eur(12.99));
        assert_eq!(m("$19.99 Save 5$"), Some((19.99, None)));
        // A label cut just after its sign has no price, not the capacity in its name.
        assert_eq!(m("Fritadeira Air Fryer Mondial 3,6L. R$"), None);
        // Thousands grouped by a space, a no-break space or a narrow one.
        for space in [" ", "\u{a0}", "\u{202f}"] {
            assert_eq!(
                money(&format!("1{space}099,00 €"), Style::default()),
                eur(1099.0)
            );
            assert_eq!(
                money(&format!("€ 12{space}345{space}678,50"), Style::default()),
                eur(12_345_678.5)
            );
        }
        assert_eq!(m("Kit 2 99,00 €"), eur(99.0));
        // The first amount wins, whatever follows it.
        let usd = |v: f64| Some((v, None));
        assert_eq!(m("R$ 1.099,90 R$ 91,66 em 12x"), brl(1099.9));
        assert_eq!(m("R$ 29,90 R$ 10,00/kg"), brl(29.9));
        assert_eq!(m("$19.99 $24.99"), usd(19.99));
        assert_eq!(m("2,49 € 1 kg = 4,98 €"), eur(2.49));
        assert_eq!(m("4,99 € 100 g (4,99 € / 100 g)"), eur(4.99));
        assert_eq!(m("12,99 € 3 für 30,00 €"), eur(12.99));
        assert_eq!(m("R$ 199,90 R$ 149,90"), brl(199.9));
        // A space joins thousands, not the numbers around a price.
        assert_eq!(m("PS5 499,99 €"), eur(499.99));
        assert_eq!(m("R$ 49,90 100 vendidos"), brl(49.9));
        assert_eq!(m("R$ 305 100 vendidos"), brl(305.0));
        assert_eq!(m("$19 100+ bought"), usd(19.0));
        assert_eq!(m("1 099 €"), eur(1099.0));
        assert_eq!(m("(1 099,00 €)"), eur(1099.0));
        // shortcut: a count before a price joins it (`Kit 2 199,00 €` reads 2,199), as
        // `ab 1 099,00 €` must; a per-site thousands separator would settle both.
        assert_eq!(m("Kit 2 199,00 €"), eur(2199.0));
        // The currency is the sign of the amount read, not the first in the text.
        assert_eq!(m("US$ 10 (R$ 50)"), Some((10.0, Some("USD".into()))));
        assert_eq!(m("1,274.50"), Some((1274.5, None)));
        // The site's own currency and separator.
        let ars = Style {
            currency: Some("ARS"),
            decimal: Some(','),
            units: None,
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
            units: None,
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
        assert_eq!(rating("4,7 de 5 estrelas"), Some(4.7));
        assert_eq!(rating("4.8"), Some(4.8));
        assert_eq!(rating("Avaliação: 4,8 de 5"), Some(4.8));
        assert_eq!(rating("12"), None);
    }
}
