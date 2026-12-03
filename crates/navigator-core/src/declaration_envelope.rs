//! A complete containment boundary, not a declaration or occurrence summary.
//!
//! In the deliberately small lexical subset below, an explicit file module owns
//! later ordinary module exports. Nested modules/aliases stay inside it. Reject all
//! attributes (including possible AutoOpen), directives, namespace fragments,
//! additional file-module headers and unsupported lexical states. Expression
//! bodies remain unknown; this evidence only excludes disjoint export scopes.
//! It cannot exclude type extensions, member dispatch or reference occurrences.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileModuleEnvelope {
    pub module: String,
    pub unknown_body_start: usize,
    pub source_len: usize,
}
impl FileModuleEnvelope {
    pub(crate) fn excludes(&self, module: &str) -> bool {
        let nested = |parent: &str, child: &str| {
            child
                .strip_prefix(parent)
                .is_some_and(|tail| tail.starts_with('.'))
        };
        !module.is_empty()
            && module != self.module
            && !nested(module, &self.module)
            && !nested(&self.module, module)
    }
}

fn ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}
fn ident_cont(b: u8) -> bool {
    ident_start(b) || b.is_ascii_digit() || b == b'\''
}
fn identifier(text: &str) -> bool {
    text.as_bytes().first().is_some_and(|b| ident_start(*b)) && text.bytes().all(ident_cont)
}
fn module_identifier(text: &str) -> bool {
    // A conservative subset which also excludes every reserved keyword.
    text.as_bytes().first().is_some_and(u8::is_ascii_uppercase) && identifier(text)
}

/// Scans every byte under the existing operation work/time/cancellation guard.
/// A refusal means unknown containment, never an empty declaration domain.
pub(crate) fn scan(source: &str) -> Option<FileModuleEnvelope> {
    if source.len() > 8 * 1024 * 1024 {
        return None;
    }
    let (header, _) = source.split_once('\n')?;
    let header = header.strip_suffix('\r').unwrap_or(header);
    let header = header.strip_prefix("module ")?.trim_matches(' ');
    let module = header
        .strip_prefix("rec ")
        .unwrap_or(header)
        .trim_matches(' ');
    if module.len() > 1024
        || module.split('.').count() > 64
        || !module.split('.').all(module_identifier)
    {
        return None;
    }
    let body = source.find('\n')? + 1;
    let bytes = source.as_bytes();
    let mut i = body;
    let mut next_check = body;
    let mut stack = Vec::new();
    // Charge long comments/literals too; these must not hide unbounded work.
    let check = |i: usize, next: &mut usize| -> Option<()> {
        if i >= *next {
            if crate::cancellation::is_cancelled()
                || !crate::document_budget::spend((i - *next) / 32 + 128)
            {
                return None;
            }
            *next = i.saturating_add(4096);
        }
        Some(())
    };
    while i < bytes.len() {
        check(i, &mut next_check)?;
        if bytes[i].is_ascii_whitespace() {
            // Tabs can change layout; this envelope does not model tab stops.
            if bytes[i] == b'\t' {
                return None;
            }
            i += 1;
        } else if bytes.get(i..i + 2) == Some(b"//") {
            while i < bytes.len() && bytes[i] != b'\n' {
                check(i, &mut next_check)?;
                i += 1;
            }
        } else if bytes.get(i..i + 2) == Some(b"(*") || bytes.get(i..i + 2) == Some(b"[<") {
            return None;
        } else if bytes[i] == b'"' || bytes.get(i..i + 2) == Some(b"@\"") {
            let verbatim = bytes[i] == b'@';
            if verbatim {
                i += 1;
            }
            if bytes.get(i..i + 3) == Some(b"\"\"\"") {
                return None;
            }
            i += 1;
            let mut closed = false;
            while i < bytes.len() {
                check(i, &mut next_check)?;
                if bytes[i] == b'"' {
                    if verbatim && bytes.get(i + 1) == Some(&b'"') {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    closed = true;
                    break;
                }
                if !verbatim && bytes[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            if !closed {
                return None;
            }
        } else if bytes[i] == b'\'' {
            // Admit simple type-variable tokens, but decline every character
            // literal rather than risk treating its quote/comment bytes as code.
            i += 1;
            if !bytes.get(i).is_some_and(|b| ident_start(*b)) {
                return None;
            }
            while bytes
                .get(i)
                .is_some_and(|b| ident_start(*b) || b.is_ascii_digit())
            {
                check(i, &mut next_check)?;
                i += 1;
            }
            if bytes.get(i) == Some(&b'\'') {
                return None;
            }
        } else if ident_start(bytes[i]) {
            let start = i;
            while i < bytes.len() && ident_cont(bytes[i]) {
                check(i, &mut next_check)?;
                i += 1;
            }
            match &source[start..i] {
                "namespace" => return None,
                "module" => {
                    // Only a nested module/alias header is permitted after the
                    // file header. No dotted/global or recursive headers here.
                    if !stack.is_empty() {
                        return None;
                    }
                    while bytes.get(i) == Some(&b' ') {
                        check(i, &mut next_check)?;
                        i += 1;
                    }
                    let name = i;
                    while i < bytes.len() && ident_cont(bytes[i]) {
                        check(i, &mut next_check)?;
                        i += 1;
                    }
                    if !module_identifier(&source[name..i]) {
                        return None;
                    }
                    while bytes.get(i) == Some(&b' ') {
                        check(i, &mut next_check)?;
                        i += 1;
                    }
                    if bytes.get(i) != Some(&b'=') {
                        return None;
                    }
                    i += 1;
                }
                _ => {}
            }
        } else {
            match bytes[i] {
                b'(' | b'[' | b'{' => {
                    if stack.len() == 128 {
                        return None;
                    }
                    stack.push(bytes[i]);
                }
                b')' | b']' | b'}' => {
                    let expected = match bytes[i] {
                        b')' => b'(',
                        b']' => b'[',
                        _ => b'{',
                    };
                    if stack.pop() != Some(expected) {
                        return None;
                    }
                }
                b'#' | b'$' | b'`' | b'\'' | b'@' | 128..=255 => return None,
                _ => {}
            }
            i += 1;
        }
    }
    if !stack.is_empty() || crate::cancellation::is_cancelled() || !crate::document_budget::spend(1)
    {
        return None;
    }
    Some(FileModuleEnvelope {
        module: module.into(),
        unknown_body_start: body,
        source_len: source.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nominal_envelope_keeps_unknown_bodies_inside_explicit_file_module() {
        let source = "module rec Wire\n// namespace NotReal\nmodule Calls =\n    let from x = [x; \"module Outside\\\"\"]\n";
        let envelope = scan(source).unwrap();
        assert!(envelope.excludes("Domain.Calls"));
        for scope in ["", "Wire", "Wire.Calls"] {
            assert!(!envelope.excludes(scope));
        }
        assert_eq!(envelope.source_len, source.len());
        assert_eq!(envelope.unknown_body_start, 16);
        assert!(!scan("module A.B\nlet x=1\n").unwrap().excludes("A"));
        assert!(scan("module Wire\nlet encode<'a> (x:'a) = x\n").is_some());
    }
    #[test]
    fn nominal_envelope_refuses_unknown_scope_and_lexical_boundaries() {
        for tail in [
            "namespace Outside\n",
            "module Outside\n",
            "module rec Outside =\n",
            "module A.B =\n",
            "[<AutoOpen>]\nmodule Nested =\n",
            "#if X\n#endif\n",
            "let x = $\"value\"\n",
            "let x = \"unclosed",
            "let x = \"\"\"triple\"\"\"",
            "(* quoted \"comment *)",
            "let x = (1]\n",
            "let x = 'a'\n",
            "let ``namespace``=1\n",
            "\tlet x=1\n",
        ] {
            assert!(scan(&format!("module Wire\n{tail}")).is_none(), "{tail}");
        }
        let deep = format!("module Wire\nlet x={}0{}", "(".repeat(129), ")".repeat(129));
        assert!(scan(&deep).is_none());
        {
            let _budget = crate::document_budget::Scope::indexed(std::time::Duration::ZERO);
            assert!(scan("module Wire\nlet x=1\n").is_none());
        }
        {
            let _budget = crate::document_budget::Scope::indexed(std::time::Duration::from_secs(1));
            assert!(crate::document_budget::spend(1_000_000));
            assert!(scan("module Wire\nlet x=1\n").is_none());
        }
        let cancellation = crate::cancellation::CancellationToken::new();
        let _scope = cancellation.enter();
        cancellation.cancel();
        assert!(scan("module Wire\nlet x=1\n").is_none());
    }
}
