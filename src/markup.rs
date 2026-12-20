//! Turns the model's markdown-ish answer into display segments.

#[derive(Debug, PartialEq)]
pub enum Seg {
    /// Pango markup for a paragraph of prose.
    Text(String),
    /// Raw text of a code block (copyable).
    Code(String),
}

pub fn segments(answer: &str) -> Vec<Seg> {
    let mut out = Vec::new();
    let mut prose: Vec<&str> = Vec::new();
    let mut code: Option<Vec<&str>> = None;

    let flush_prose = |prose: &mut Vec<&str>, out: &mut Vec<Seg>| {
        let joined = prose.join("\n");
        let t = joined.trim();
        if !t.is_empty() {
            out.push(Seg::Text(inline(t)));
        }
        prose.clear();
    };

    for line in answer.lines() {
        let is_fence = line.trim_start().starts_with("```");
        match (&mut code, is_fence) {
            (None, true) => {
                flush_prose(&mut prose, &mut out);
                code = Some(Vec::new());
            }
            (Some(c), true) => {
                push_code(&mut out, c);
                code = None;
            }
            (Some(c), false) => c.push(line),
            (None, false) => prose.push(line),
        }
    }
    // An unclosed fence (still streaming) is shown as code so far.
    if let Some(c) = &code {
        push_code(&mut out, c);
    }
    flush_prose(&mut prose, &mut out);
    out
}

fn push_code(out: &mut Vec<Seg>, lines: &[&str]) {
    let s = lines.join("\n");
    let s = s.trim_matches('\n');
    if !s.trim().is_empty() {
        out.push(Seg::Code(s.to_string()));
    }
}

pub fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            _ => o.push(ch),
        }
    }
    o
}

/// `code`, **bold** and `# heading` lines to Pango markup.
pub fn inline(text: &str) -> String {
    let mut out = String::new();
    for (i, raw) in text.lines().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let heading = raw.trim_start().starts_with('#');
        let line = if heading { raw.trim_start().trim_start_matches('#').trim_start() } else { raw };
        if heading {
            out.push_str("<b>");
        }
        out.push_str(&inline_line(line));
        if heading {
            out.push_str("</b>");
        }
    }
    out
}

fn inline_line(line: &str) -> String {
    let mut out = String::new();
    let mut in_code = false;
    let mut in_bold = false;
    let mut rest = line;
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix('`') {
            out.push_str(if in_code { "</tt>" } else { "<tt>" });
            in_code = !in_code;
            rest = r;
        } else if let (false, Some(r)) = (in_code, rest.strip_prefix("**")) {
            out.push_str(if in_bold { "</b>" } else { "<b>" });
            in_bold = !in_bold;
            rest = r;
        } else {
            let ch = rest.chars().next().unwrap();
            out.push_str(&escape(&ch.to_string()));
            rest = &rest[ch.len_utf8()..];
        }
    }
    if in_code {
        out.push_str("</tt>");
    }
    if in_bold {
        out.push_str("</b>");
    }
    out
}

/// What Ctrl+C copies when nothing is selected: the first command, else the whole answer.
pub fn primary_copy(answer: &str) -> String {
    segments(answer)
        .into_iter()
        .find_map(|s| match s {
            Seg::Code(c) => Some(c),
            _ => None,
        })
        .unwrap_or_else(|| answer.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_code_and_prose() {
        let s = segments("```fish\ntar -xzf a.tar.gz\n```\nExtracts here.");
        assert_eq!(s, vec![Seg::Code("tar -xzf a.tar.gz".into()), Seg::Text("Extracts here.".into())]);
    }

    #[test]
    fn unclosed_fence_while_streaming() {
        assert_eq!(segments("```\nls -la"), vec![Seg::Code("ls -la".into())]);
    }

    #[test]
    fn inline_markup_is_escaped() {
        assert_eq!(inline("use `a < b` and **View**"), "use <tt>a &lt; b</tt> and <b>View</b>");
        assert_eq!(inline("`unclosed"), "<tt>unclosed</tt>");
        assert_eq!(inline("## Steps"), "<b>Steps</b>");
        assert_eq!(inline("`a**b`"), "<tt>a**b</tt>");
    }

    #[test]
    fn copy_prefers_first_command() {
        assert_eq!(primary_copy("x\n```\nls\n```\n```\npwd\n```"), "ls");
        assert_eq!(primary_copy("  just text "), "just text");
    }
}
