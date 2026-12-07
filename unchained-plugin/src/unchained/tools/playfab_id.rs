pub(crate) const MAX_LEN: usize = 64;

pub(crate) fn valid_account_id_string(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_LEN && id.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(crate) fn normalize(id: &str) -> Result<String, &'static str> {
    valid_account_id_string(id)
        .then(|| id.to_ascii_uppercase())
        .ok_or("invalid PlayFab ID")
}

#[cfg(test)]
mod tests {
    use super::*;
    use test_case::test_case;

    #[test_case("aBc", Some("ABC"); "hex")]
    #[test_case("", None; "empty")]
    #[test_case("xyz", None; "not hex")]
    #[test_case(&"a".repeat(MAX_LEN + 1), None; "too long")]
    fn normalizes_only_valid_ids(id: &str, expected: Option<&str>) {
        assert_eq!(normalize(id).ok().as_deref(), expected);
    }
}
