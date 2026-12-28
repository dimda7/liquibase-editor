//! Removes connection secrets from JDBC URLs and process output.

const HIDDEN: &str = "[скрыто]";

pub(super) fn sanitize(text: &str, password: &str) -> String {
    let mut text = masked_url(text);
    if !password.is_empty() {
        text = text.replace(password, HIDDEN);
    }
    text
}

pub(super) fn masked_url(text: &str) -> String {
    let mut result = String::new();
    let mut tail = text;
    while let Some(start) = tail.to_ascii_lowercase().find("jdbc:") {
        result.push_str(&tail[..start]);
        tail = &tail[start..];
        let end = tail
            .find(['\n', '\r', '\t', '\'', '"', '<', '>'])
            .unwrap_or(tail.len());
        let candidate = &tail[..end];
        let lower = candidate.to_ascii_lowercase();
        let credential_parameter =
            lower
                .split(['?', '&', ';', '(', ',', ')'])
                .skip(1)
                .any(|part| {
                    part.split_once('=').is_some_and(|(key, _)| {
                        let key = key.trim();
                        key.contains("password")
                            || key.contains("token")
                            || matches!(key, "pwd" | "user" | "username" | "user id")
                    })
                });
        let userinfo = candidate.split_once("://").is_some_and(|(_, rest)| {
            rest.split(['/', '?', ';', ' '])
                .next()
                .is_some_and(|authority| authority.contains('@'))
        });
        let oracle_login = lower.strip_prefix("jdbc:oracle:thin:").is_some_and(|rest| {
            rest.split_once('@')
                .is_some_and(|(login, _)| !login.is_empty())
        });
        result.push_str(if credential_parameter || userinfo || oracle_login {
            HIDDEN
        } else {
            candidate
        });
        tail = &tail[end..];
    }
    result.push_str(tail);
    result
}
