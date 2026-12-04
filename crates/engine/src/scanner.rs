#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommentSyntax {
    SlashAndBlock,
    HashAndTripleQuote,
    SqlDashAndBlock,
    LuaDashAndBracket,
    HtmlComment,
    CssBlockOnly,
    HashOnly,
    PrismaSlash,
    None,
}

#[derive(Clone, Debug)]
pub struct StringLiteral {
    pub value: String,
}

#[derive(Clone, Debug)]
pub struct ScannedLine<'a> {
    pub line_no: u32,
    pub raw: &'a str,
    pub code: String,
    pub strings: Vec<StringLiteral>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LexState {
    Normal,
    BlockComment,
    HtmlComment,
    LuaBlockComment,
    TripleDoubleQuote,
    TripleSingleQuote,
    BacktickTemplate,
}

pub fn scan_source<'a>(source: &'a str, syntax: CommentSyntax) -> Vec<ScannedLine<'a>> {
    let mut out = Vec::new();
    let mut state = LexState::Normal;

    for (idx, raw) in source.lines().enumerate() {
        let line_no = (idx + 1) as u32;
        let mut code = String::with_capacity(raw.len());
        let mut strings = Vec::new();
        let chars: Vec<char> = raw.chars().collect();
        let len = chars.len();
        let mut i = 0;

        while i < len {
            match state {
                LexState::BlockComment => {
                    if i + 1 < len && chars[i] == '*' && chars[i + 1] == '/' {
                        state = LexState::Normal;
                        code.push(' ');
                        code.push(' ');
                        i += 2;
                    } else {
                        code.push(' ');
                        i += 1;
                    }
                }
                LexState::HtmlComment => {
                    if i + 2 < len && chars[i] == '-' && chars[i + 1] == '-' && chars[i + 2] == '>'
                    {
                        state = LexState::Normal;
                        code.push_str("   ");
                        i += 3;
                    } else {
                        code.push(' ');
                        i += 1;
                    }
                }
                LexState::LuaBlockComment => {
                    if i + 1 < len && chars[i] == ']' && chars[i + 1] == ']' {
                        state = LexState::Normal;
                        code.push_str("  ");
                        i += 2;
                    } else {
                        code.push(' ');
                        i += 1;
                    }
                }
                LexState::TripleDoubleQuote => {
                    if i + 2 < len && chars[i] == '"' && chars[i + 1] == '"' && chars[i + 2] == '"'
                    {
                        state = LexState::Normal;
                        code.push_str("\"\"\"");
                        i += 3;
                    } else {
                        code.push(' ');
                        i += 1;
                    }
                }
                LexState::TripleSingleQuote => {
                    if i + 2 < len
                        && chars[i] == '\''
                        && chars[i + 1] == '\''
                        && chars[i + 2] == '\''
                    {
                        state = LexState::Normal;
                        code.push_str("'''");
                        i += 3;
                    } else {
                        code.push(' ');
                        i += 1;
                    }
                }
                LexState::BacktickTemplate => {
                    let mut val = String::new();
                    while i < len {
                        if chars[i] == '\\' && i + 1 < len {
                            val.push(chars[i + 1]);
                            code.push(' ');
                            code.push(' ');
                            i += 2;
                        } else if chars[i] == '`' {
                            state = LexState::Normal;
                            code.push('`');
                            i += 1;
                            break;
                        } else {
                            val.push(chars[i]);
                            code.push(' ');
                            i += 1;
                        }
                    }
                    if !val.is_empty() {
                        strings.push(StringLiteral { value: val });
                    }
                }
                LexState::Normal => {
                    let ch = chars[i];
                    // Check comment starts first
                    if matches!(
                        syntax,
                        CommentSyntax::SlashAndBlock | CommentSyntax::PrismaSlash
                    ) && i + 1 < len
                        && ch == '/'
                        && chars[i + 1] == '/'
                    {
                        break;
                    }
                    if matches!(
                        syntax,
                        CommentSyntax::SlashAndBlock
                            | CommentSyntax::CssBlockOnly
                            | CommentSyntax::SqlDashAndBlock
                    ) && i + 1 < len
                        && ch == '/'
                        && chars[i + 1] == '*'
                    {
                        state = LexState::BlockComment;
                        code.push_str("  ");
                        i += 2;
                        continue;
                    }
                    if matches!(
                        syntax,
                        CommentSyntax::HashAndTripleQuote | CommentSyntax::HashOnly
                    ) && ch == '#'
                    {
                        break;
                    }
                    if syntax == CommentSyntax::SqlDashAndBlock
                        && i + 1 < len
                        && ch == '-'
                        && chars[i + 1] == '-'
                    {
                        break;
                    }
                    if syntax == CommentSyntax::LuaDashAndBracket
                        && i + 1 < len
                        && ch == '-'
                        && chars[i + 1] == '-'
                    {
                        if i + 3 < len && chars[i + 2] == '[' && chars[i + 3] == '[' {
                            state = LexState::LuaBlockComment;
                            code.push_str("    ");
                            i += 4;
                            continue;
                        } else {
                            break;
                        }
                    }
                    if syntax == CommentSyntax::HtmlComment
                        && i + 3 < len
                        && ch == '<'
                        && chars[i + 1] == '!'
                        && chars[i + 2] == '-'
                        && chars[i + 3] == '-'
                    {
                        state = LexState::HtmlComment;
                        code.push_str("    ");
                        i += 4;
                        continue;
                    }

                    // Check triple-quoted strings
                    if syntax == CommentSyntax::HashAndTripleQuote && i + 2 < len {
                        if ch == '"' && chars[i + 1] == '"' && chars[i + 2] == '"' {
                            i += 3;
                            code.push_str("\"\"\"");
                            let mut val = String::new();
                            let mut closed = false;
                            while i < len {
                                if i + 2 < len
                                    && chars[i] == '"'
                                    && chars[i + 1] == '"'
                                    && chars[i + 2] == '"'
                                {
                                    code.push_str("\"\"\"");
                                    i += 3;
                                    closed = true;
                                    break;
                                }
                                val.push(chars[i]);
                                code.push(' ');
                                i += 1;
                            }
                            if !val.is_empty() {
                                strings.push(StringLiteral { value: val });
                            }
                            if !closed {
                                state = LexState::TripleDoubleQuote;
                            }
                            continue;
                        }
                        if ch == '\'' && chars[i + 1] == '\'' && chars[i + 2] == '\'' {
                            i += 3;
                            code.push_str("'''");
                            let mut val = String::new();
                            let mut closed = false;
                            while i < len {
                                if i + 2 < len
                                    && chars[i] == '\''
                                    && chars[i + 1] == '\''
                                    && chars[i + 2] == '\''
                                {
                                    code.push_str("'''");
                                    i += 3;
                                    closed = true;
                                    break;
                                }
                                val.push(chars[i]);
                                code.push(' ');
                                i += 1;
                            }
                            if !val.is_empty() {
                                strings.push(StringLiteral { value: val });
                            }
                            if !closed {
                                state = LexState::TripleSingleQuote;
                            }
                            continue;
                        }
                    }

                    // Single-line string literals (double, single, backtick)
                    if ch == '"'
                        || ch == '\''
                        || (ch == '`' && syntax == CommentSyntax::SlashAndBlock)
                    {
                        // Avoid Rust lifetime `'a` being treated as an unclosed string literal!
                        if ch == '\'' && syntax == CommentSyntax::SlashAndBlock {
                            if is_rust_lifetime_tick(&chars, i) {
                                code.push(ch);
                                i += 1;
                                continue;
                            }
                        }
                        let quote = ch;
                        code.push(quote);
                        i += 1;
                        let mut val = String::new();
                        let mut closed = false;
                        while i < len {
                            if chars[i] == '\\' && i + 1 < len {
                                val.push(chars[i + 1]);
                                code.push(' ');
                                code.push(' ');
                                i += 2;
                            } else if chars[i] == quote {
                                code.push(quote);
                                i += 1;
                                closed = true;
                                break;
                            } else {
                                val.push(chars[i]);
                                code.push(' ');
                                i += 1;
                            }
                        }
                        strings.push(StringLiteral { value: val });
                        if !closed && quote == '`' {
                            state = LexState::BacktickTemplate;
                        }
                        continue;
                    }

                    code.push(ch);
                    i += 1;
                }
            }
        }

        out.push(ScannedLine {
            line_no,
            raw,
            code,
            strings,
        });
    }

    out
}

fn is_rust_lifetime_tick(chars: &[char], tick_idx: usize) -> bool {
    let len = chars.len();
    if tick_idx + 1 >= len {
        return true;
    }
    let next = chars[tick_idx + 1];
    if !(next.is_ascii_alphabetic() || next == '_') {
        return false;
    }
    // If followed by `'`, it's a char literal `'x'`
    if tick_idx + 2 < len && chars[tick_idx + 2] == '\'' {
        return false;
    }
    true
}

pub fn extract_sql_table_targets(sql: &str) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    let tokens: Vec<&str> = sql
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | '(' | ')' | ';'))
        .filter(|t| !t.is_empty())
        .collect();

    let mut i = 0;
    while i < tokens.len() {
        let upper = tokens[i].to_ascii_uppercase();
        match upper.as_str() {
            "FROM" | "JOIN" => {
                if let Some(tbl) = tokens.get(i + 1).and_then(|t| clean_sql_ident(t)) {
                    out.push(("SELECT", tbl));
                }
                i += 1;
            }
            "INTO" => {
                if i > 0 && tokens[i - 1].eq_ignore_ascii_case("INSERT") {
                    if let Some(tbl) = tokens.get(i + 1).and_then(|t| clean_sql_ident(t)) {
                        out.push(("INSERT", tbl));
                    }
                }
                i += 1;
            }
            "UPDATE" => {
                if let Some(tbl) = tokens.get(i + 1).and_then(|t| clean_sql_ident(t)) {
                    out.push(("UPDATE", tbl));
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    out
}

pub fn clean_sql_ident(raw: &str) -> Option<String> {
    let trimmed = raw.trim_matches(|c: char| matches!(c, '"' | '`' | '[' | ']' | ';'));
    let last = trimmed.rsplit('.').next().unwrap_or(trimmed);
    if last.is_empty() {
        return None;
    }
    let upper = last.to_ascii_uppercase();
    if matches!(
        upper.as_str(),
        "SELECT" | "WHERE" | "SET" | "VALUES" | "ON" | "AS" | "LATERAL" | "ONLY"
    ) {
        return None;
    }
    if last
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
    {
        Some(last.to_string())
    } else {
        None
    }
}
