use regex::Regex;
use std::path::Path;
use std::sync::LazyLock;

const EXCLUDED_DIRS: &[&str] = &[
    ".git",
    ".svn",
    ".hg",
    ".codeatlas",
    "node_modules",
    "vendor",
    "venv",
    ".venv",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".cache",
    ".gradle",
    ".idea",
    ".vs",
    ".next",
    ".nuxt",
    ".svelte-kit",
    ".turbo",
    ".wrangler",
    "dist",
    "build",
    "target",
    "coverage",
    "obj",
    "bin",
    "library",
    "temp",
    "logs",
    ".godot",
    "pods",
    "deriveddata",
    "site-packages",
    ".ssh",
    ".aws",
    ".secrets",
    ".cipd",
    ".work",
];

pub(crate) fn skip_entry(path: &Path, directory: bool) -> bool {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    if directory {
        return EXCLUDED_DIRS.contains(&name.as_str());
    }
    let extension = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    name.starts_with(".env")
        || name.starts_with("id_rsa")
        || name.starts_with("id_ed25519")
        || name.contains("service-account")
        || name.contains("service_account")
        || matches!(
            name.as_str(),
            ".npmrc"
                | ".pypirc"
                | ".netrc"
                | "credentials"
                | "secrets"
                | "credentials.json"
                | "secrets.yml"
                | "secrets.yaml"
                | "secrets.json"
                | "google-services.json"
                | "package-lock.json"
                | "pnpm-lock.yaml"
                | "yarn.lock"
        )
        || matches!(
            extension.as_str(),
            "pem"
                | "key"
                | "ppk"
                | "pfx"
                | "p12"
                | "jks"
                | "keystore"
                | "kdbx"
                | "db"
                | "sqlite"
                | "sqlite3"
                | "bak"
                | "dump"
                | "exe"
                | "dll"
                | "so"
                | "o"
                | "obj"
                | "class"
                | "jar"
                | "pyc"
                | "pyo"
                | "png"
                | "jpg"
                | "jpeg"
                | "gif"
                | "webp"
                | "ico"
                | "svg"
                | "woff"
                | "woff2"
                | "mp3"
                | "mp4"
                | "wav"
                | "zip"
                | "7z"
                | "gz"
                | "pdf"
                | "docx"
                | "xlsx"
        )
        || name.ends_with(".min.js")
        || name.ends_with(".min.css")
        || name.ends_with(".map")
}

static PRIVATE_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?(?:-----END [A-Z0-9 ]*PRIVATE KEY-----|\z)",
    )
    .expect("valid private-key pattern")
});
static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:gh[pousr]_[A-Z0-9_]{20,}|github_pat_[A-Z0-9_]{20,}|xox[baprs]-[A-Z0-9-]{15,}|(?:AKIA|ASIA)[A-Z0-9]{16}|sk-(?:proj-)?[A-Z0-9_-]{20,}|eyJ[A-Z0-9_-]{8,}\.eyJ[A-Z0-9_-]{8,}\.[A-Z0-9_-]{8,})\b")
        .expect("valid token pattern")
});
static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?ix)
        (\b[A-Z0-9_-]*(?:password|passwd|api[_-]?key|access[_-]?token|auth[_-]?token|client[_-]?secret|private[_-]?key|signing[_-]?key|database[_-]?url|db[_-]?url|credentials|secret|token)[A-Z0-9_-]*["']?\s*[:=][\x20\t]*)
        ("[^"\r\n]{1,}"|'[^'\r\n]{1,}'|[A-Z0-9_./+@-]{8,})
    "#).expect("valid assignment pattern")
});
static URL_AUTH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(\b[a-z][a-z0-9+.-]*://)[^/\s:'\x22]+:[^@\s'\x22]+@")
        .expect("valid URL pattern")
});

pub(crate) fn redact(text: &str) -> String {
    let no_keys = PRIVATE_KEY.replace_all(text, |caps: &regex::Captures<'_>| {
        let newlines = caps[0].bytes().filter(|&byte| byte == b'\n').count();
        format!("REDACTED{}", "\n".repeat(newlines))
    });
    let no_urls = URL_AUTH.replace_all(&no_keys, "1REDACTED@");
    let no_assignments = ASSIGNMENT.replace_all(&no_urls, |caps: &regex::Captures<'_>| {
        let value = &caps[2];
        match value.as_bytes()[0] {
            b'"' => format!("{}\"REDACTED\"", &caps[1]),
            b'\'' => format!("{}'REDACTED'", &caps[1]),
            _ => format!("{}REDACTED", &caps[1]),
        }
    });
    TOKEN.replace_all(&no_assignments, "REDACTED").into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_assignments_tokens_and_multiline_keys() {
        let original = "const accessToken = 'abc';\nlet url = 'postgres://user:password@host/db';\n-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----\ngh_test_token";
        let doc = redact(original);
        assert_eq!(original.lines().count(), doc.lines().count());
        assert!(!doc.contains("user:password"));
        assert!(!doc.contains("'abc'"));
        assert!(!doc.contains("BEGIN PRIVATE KEY"));
        assert!(doc.contains("let url"));
    }
}
