//! SteamIDs as a search takes them, in any of the forms people copy them in
//!
//! Every form names an individual account in the public universe, which is what TF2 players are:
//! the 64-bit ID is this base plus the account number.

/// The 64-bit SteamID of account 0, an individual in the public universe
const INDIVIDUAL_BASE: u64 = 76_561_197_960_265_728;

/// What a value is, as a SteamID
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shape {
    /// The 64-bit ID it names
    Id(u64),
    /// A custom profile URL, `steamcommunity.com/id/<name>`, which only Steam can turn into an ID
    Vanity,
    /// Something else, such as a name
    NotAnId,
}

/// The SteamID that `text` names, going by its shape:
///
/// - 64-bit, 17 digits: `76561197970669109`
/// - SteamID3, with or without its brackets: `[U:1:10403381]`, `U:1:10403381`
/// - SteamID2, in any universe: `STEAM_0:1:5201690`, `STEAM_1:1:5201690`
/// - a profile URL, with or without its scheme, `www.` and trailing parts:
///   `https://steamcommunity.com/profiles/76561197970669109/`
///
/// Letters are taken in either case.
pub(crate) fn parse(text: &str) -> Shape {
    let id = steam64(text)
        .or_else(|| steam3(text))
        .or_else(|| steam2(text));
    if let Some(id) = id {
        return Shape::Id(id);
    }
    profile_url(text)
}

/// A 64-bit ID as its SteamID3, `[U:1:n]`, which profiles and the scoreboard show
#[must_use]
pub fn steam3_text(id: u64) -> String {
    format!("[U:1:{}]", id.saturating_sub(INDIVIDUAL_BASE))
}

/// A 64-bit ID: 17 digits, within the individual accounts
fn steam64(text: &str) -> Option<u64> {
    if text.len() != 17 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let id: u64 = text.parse().ok()?;
    let account = id.checked_sub(INDIVIDUAL_BASE)?;
    u32::try_from(account).is_ok().then_some(id)
}

/// `[U:1:n]` or `U:1:n`
fn steam3(text: &str) -> Option<u64> {
    let inner = text
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(text);
    let rest = strip_prefix_ignore_case(inner, "u:1:")?;
    from_account(account_number(rest)?)
}

/// `STEAM_X:Y:Z`, the account number being `2Z + Y`
fn steam2(text: &str) -> Option<u64> {
    let rest = strip_prefix_ignore_case(text, "steam_")?;
    let mut parts = rest.split(':');
    let (universe, y, z) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || !matches!(universe, "0" | "1" | "2" | "3" | "4" | "5") {
        return None;
    }
    let y = match y {
        "0" => 0,
        "1" => 1,
        _ => return None,
    };
    let account = account_number(z)?.checked_mul(2)?.checked_add(y)?;
    from_account(account)
}

/// `steamcommunity.com/profiles/<64-bit ID>`, or `/id/<name>`, which is a [`Shape::Vanity`]
fn profile_url(text: &str) -> Shape {
    let rest = strip_prefix_ignore_case(text, "https://")
        .or_else(|| strip_prefix_ignore_case(text, "http://"))
        .unwrap_or(text);
    let rest = strip_prefix_ignore_case(rest, "www.").unwrap_or(rest);
    let Some(path) = strip_prefix_ignore_case(rest, "steamcommunity.com/") else {
        return Shape::NotAnId;
    };
    if let Some(id) = strip_prefix_ignore_case(path, "profiles/") {
        let id = id.split('/').next().unwrap_or_default();
        return steam64(id).map_or(Shape::NotAnId, Shape::Id);
    }
    match strip_prefix_ignore_case(path, "id/") {
        Some(name) if !name.is_empty() && !name.starts_with('/') => Shape::Vanity,
        _ => Shape::NotAnId,
    }
}

/// An account number: digits only, which fit 32 bits
fn account_number(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let account: u32 = text.parse().ok()?;
    Some(u64::from(account))
}

fn from_account(account: u64) -> Option<u64> {
    u32::try_from(account).ok()?;
    INDIVIDUAL_BASE.checked_add(account)
}

/// `text` after `prefix`, which is ASCII, in either case
fn strip_prefix_ignore_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let (start, rest) = text.split_at_checked(prefix.len())?;
    start.eq_ignore_ascii_case(prefix).then_some(rest)
}

#[cfg(test)]
mod tests {
    use super::{Shape, parse};

    const ID: Shape = Shape::Id(76_561_197_970_669_109);

    #[test]
    fn test_every_form_names_the_same_account() {
        for text in [
            "76561197970669109",
            "[U:1:10403381]",
            "U:1:10403381",
            "[u:1:10403381]",
            "STEAM_0:1:5201690",
            "STEAM_1:1:5201690",
            "steam_0:1:5201690",
            "https://steamcommunity.com/profiles/76561197970669109",
            "https://steamcommunity.com/profiles/76561197970669109/",
            "http://www.steamcommunity.com/profiles/76561197970669109/games",
            "steamcommunity.com/profiles/76561197970669109",
            "HTTPS://SteamCommunity.com/Profiles/76561197970669109",
        ] {
            assert_eq!(parse(text), ID, "{text}");
        }
        // The analyser's own example
        assert_eq!(parse("[U:1:12345]"), Shape::Id(76_561_197_960_278_073));
        assert_eq!(parse("STEAM_0:0:0"), Shape::Id(76_561_197_960_265_728));
    }

    #[test]
    fn test_vanity_urls() {
        for text in [
            "https://steamcommunity.com/id/sherlock",
            "https://steamcommunity.com/id/sherlock/",
            "steamcommunity.com/id/x",
        ] {
            assert_eq!(parse(text), Shape::Vanity, "{text}");
        }
    }

    #[test]
    fn test_what_isnt_an_id() {
        for text in [
            "",
            "12345",
            "Sherlock",
            "7656119797066910",
            "765611979706691090",
            // Below and past the individual accounts
            "76561197960265727",
            "76561202255233024",
            "7656119797066910x",
            "[U:1:]",
            "[U:1:x]",
            "[U:0:5]",
            "[G:1:5]",
            "[U:1:4294967296]",
            "STEAM_0:2:5",
            "STEAM_6:1:5",
            "STEAM_0:1",
            "STEAM_0:1:5:6",
            // 2Z + 1 past 32 bits
            "STEAM_0:1:2147483648",
            "https://steamcommunity.com/profiles/",
            "https://steamcommunity.com/profiles/123",
            "https://steamcommunity.com/id/",
            "https://example.com/profiles/76561197970669109",
            "€uro",
        ] {
            assert_eq!(parse(text), Shape::NotAnId, "{text}");
        }
    }
}
