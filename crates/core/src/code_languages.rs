use std::sync::LazyLock;

use regex::Regex;

/// A code block language as Teams offers it: the id its `language-*` class carries and the name shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodeLanguage {
    pub id: &'static str,
    pub name: &'static str,
}

pub const PLAIN_LANGUAGE: &str = "plaintext";

const fn language(id: &'static str, name: &'static str) -> CodeLanguage {
    CodeLanguage { id, name }
}

/// Teams' code block picker, in its order, from the class map of its code block editor
/// (Teams web). Its Shell row sends `language-bash` like Bash, so it is left out here.
/// A new language is one row here, and a grammar in the app's highlighter if it gets colours.
pub const CODE_LANGUAGES: &[CodeLanguage] = &[
    language(PLAIN_LANGUAGE, "Plain Text"),
    language("bash", "Bash"),
    language("c", "C"),
    language("cpp", "C++"),
    language("csharp", "C#"),
    language("css", "CSS"),
    language("dart", "Dart"),
    language("dockerFile", "DockerFile"),
    language("dos", "DOS"),
    language("go", "Go"),
    language("graphql", "GraphQL"),
    language("html", "HTML"),
    language("http", "HTTP"),
    language("java", "Java"),
    language("javascript", "JavaScript"),
    language("json", "JSON"),
    language("jsp", "JSP"),
    language("jsx", "JSX"),
    language("kotlin", "Kotlin"),
    language("kql", "KQL"),
    language("latex", "LaTeX"),
    language("lisp", "Lisp"),
    language("markdown", "Markdown"),
    language("objectivec", "Objective-C"),
    language("octave", "Octave"),
    language("perl", "Perl"),
    language("php", "PHP"),
    language("powershell", "PowerShell"),
    language("python", "Python"),
    language("r", "R"),
    language("ruby", "Ruby"),
    language("rust", "Rust"),
    language("scala", "Scala"),
    language("scss", "SCSS"),
    language("sql", "SQL"),
    language("swift", "Swift"),
    language("typescript", "TypeScript"),
    language("vbnet", "VB.NET"),
    language("vbscript", "VBScript"),
    language("verilog", "Verilog"),
    language("vhdl", "VHDL"),
    language("xml", "XML"),
    language("yaml", "YAML"),
];

/// Short names people type after ``` that mean one of Teams' languages.
const ALIASES: &[(&str, &str)] = &[
    ("text", PLAIN_LANGUAGE),
    ("txt", PLAIN_LANGUAGE),
    ("sh", "bash"),
    ("shell", "bash"),
    ("zsh", "bash"),
    ("c++", "cpp"),
    ("cs", "csharp"),
    ("c#", "csharp"),
    ("docker", "dockerFile"),
    ("bat", "dos"),
    ("cmd", "dos"),
    ("golang", "go"),
    ("js", "javascript"),
    ("kt", "kotlin"),
    ("tex", "latex"),
    ("md", "markdown"),
    ("objc", "objectivec"),
    ("matlab", "octave"),
    ("ps1", "powershell"),
    ("py", "python"),
    ("rb", "ruby"),
    ("rs", "rust"),
    ("ts", "typescript"),
    ("tsx", "typescript"),
    ("vb", "vbnet"),
    ("svg", "xml"),
    ("yml", "yaml"),
];

/// Teams' language for an id or a common short name, in any case.
pub fn code_language(id: &str) -> Option<&'static CodeLanguage> {
    let id = ALIASES
        .iter()
        .find(|(alias, _)| alias.eq_ignore_ascii_case(id))
        .map_or(id, |(_, target)| target);
    CODE_LANGUAGES
        .iter()
        .find(|language| language.id.eq_ignore_ascii_case(id))
}

/// What gives a language away: each pattern found counts its points.
const HINTS: &[(&str, &[(&str, u32)])] = &[
    (
        "sql",
        &[
            (r"(?i)\bselect\b[\s\S]+\bfrom\b", 3),
            (r"(?i)\binsert\s+into\b|\bdelete\s+from\b", 3),
            (
                r"(?i)\b(create|alter|drop)\s+(table|view|index|database)\b",
                3,
            ),
            (r"(?i)\bupdate\s+\S+\s+set\b", 3),
        ],
    ),
    (
        "php",
        &[
            (r"<\?php", 5),
            (r"\$\w+\s*->\s*\w+|\$this\b", 3),
            (r"(?m)^\s*\$\w+\s*=.*;\s*$", 3),
        ],
    ),
    (
        "python",
        &[
            (r"(?m)^\s*(async\s+)?def\s+\w+\(.*\).*:", 3),
            (r"(?m)^\s*from\s+[\w.]+\s+import\s", 3),
            (
                r"(?m)^\s*(if|elif|for|while|class|with|try|except)\b[^{]*:\s*$",
                2,
            ),
            (r"(?m)^import\s+\w+(\.\w+)*\s*$", 2),
            (r"\bprint\(|\bself\.", 1),
        ],
    ),
    (
        "rust",
        &[
            (r"\bfn\s+\w+.*\{|\bfn\s+\w+\(.*\)\s*->", 3),
            (r"\blet\s+mut\b|\bimpl\b.*\{|\bpub\s+(fn|struct|enum)\b", 3),
            (r"\b(println|format|vec)!|&mut\s|::<", 2),
        ],
    ),
    (
        "go",
        &[
            (r"(?m)^package\s+\w+\s*$", 2),
            (r"\bfunc\s+(\(\w+\s+\*?\w+\)\s*)?\w+\(", 3),
            (r"\w+\s*:=\s|\bfmt\.", 2),
        ],
    ),
    (
        "typescript",
        &[
            (r"\binterface\s+\w+\s*\{", 2),
            (r"[\w)]\??:\s*(string|number|boolean|void|any|unknown)\b", 3),
            (r"\b(const|let)\s+\w+\s*:\s*\w+", 2),
        ],
    ),
    (
        "javascript",
        &[
            (r"\b(const|let|var)\s+[\w{\[][^=]*=", 2),
            (r"=>\s*[{(\w]", 2),
            (r"\bfunction\b\s*\w*\(.*\)\s*\{", 2),
            (r"\bconsole\.\w+\(|\bdocument\.|\brequire\(", 3),
        ],
    ),
    (
        "java",
        &[
            (
                r"\bpublic\s+(static\s+)?(final\s+)?(class|void|interface)\b",
                2,
            ),
            (r"\bSystem\.out\.", 4),
            (r"(?m)^import\s+java", 4),
        ],
    ),
    (
        "csharp",
        &[
            (r"(?m)^using\s+[\w.]+;", 3),
            (r"\bnamespace\s+[\w.]+", 2),
            (r"\bConsole\.Write|\{\s*get;", 4),
        ],
    ),
    (
        "cpp",
        &[
            (
                r"#include\s*<(iostream|string|vector|map|memory|algorithm)>",
                4,
            ),
            (r"\bstd::|\bcout\s*<<", 4),
        ],
    ),
    (
        "c",
        &[
            (r#"#include\s*[<"]\w+\.h[>"]"#, 3),
            (r"\bint\s+main\s*\(", 2),
            (r"\bprintf\(|\bmalloc\(", 1),
        ],
    ),
    (
        "html",
        &[
            (r"(?i)<!doctype\s+html|<html\b", 5),
            (
                r"(?i)</(div|span|p|a|ul|li|table|body|head|button|h[1-6])>",
                3,
            ),
        ],
    ),
    ("xml", &[(r"<\?xml\b", 5), (r"<(\w+)[^>]*>[^<]*</\w+>", 2)]),
    (
        "css",
        &[(
            r"(?m)[.#]?[\w-]+\s*\{[^{}]*[\w-]+\s*:\s*[^;{}]+;[^{}]*\}",
            3,
        )],
    ),
    (
        "bash",
        &[
            (r"^#!.*\b(ba|z)?sh\b", 5),
            (
                r"(?m)^\s*(\$\s+)?(sudo|apt|apt-get|cd|ls|grep|curl|chmod|mkdir|git|docker|npm|echo|export|pkill)\s+\S",
                2,
            ),
            (r"\bfi\b|\bdone\b|\$\(|\s&&\s|\s\|\s", 1),
        ],
    ),
    (
        "powershell",
        &[(
            r"\b(Get|Set|New|Remove|Write|Start|Stop|Import)-[A-Z]\w+",
            3,
        )],
    ),
    (
        "dockerFile",
        &[
            (r"(?m)^FROM\s+\S+", 2),
            (r"(?m)^(RUN|COPY|ENTRYPOINT|CMD|WORKDIR)\s+\S", 2),
        ],
    ),
    (
        "yaml",
        &[(
            r"(?m)\A(---\s*\n)?[\w-]+:[^\n;{]*\n(\s+-?\s*[\w-]+:|\s*-\s|[\w-]+:\s)",
            2,
        )],
    ),
];
/// Below this the text could be anything.
const ENOUGH_POINTS: u32 = 2;

static COMPILED_HINTS: LazyLock<Vec<(&str, Vec<(Regex, u32)>)>> = LazyLock::new(|| {
    HINTS
        .iter()
        .map(|(language, hints)| {
            let hints = hints
                .iter()
                .map(|(pattern, points)| (Regex::new(pattern).expect("a valid hint"), *points))
                .collect();
            (*language, hints)
        })
        .collect()
});

/// The language `code` is most likely written in, `None` when it gives too little away.
pub fn detect_code_language(code: &str) -> Option<&'static str> {
    let trimmed = code.trim();
    if trimmed.starts_with(['{', '['])
        && trimmed.len() > 2
        && serde_json::from_str::<serde_json::Value>(trimmed).is_ok()
    {
        return Some("json");
    }
    let mut best: Option<(&'static str, u32)> = None;
    for (language, hints) in COMPILED_HINTS.iter() {
        let points: u32 = hints
            .iter()
            .filter(|(hint, _)| hint.is_match(trimmed))
            .map(|(_, points)| points)
            .sum();
        // The first language wins a tie.
        if points >= ENOUGH_POINTS && best.is_none_or(|(_, most)| points > most) {
            best = Some((language, points));
        }
    }
    best.map(|(language, _)| language)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_is_recognised_and_plain_words_are_not() {
        for (code, language) in [
            ("select * from table", "sql"),
            ("{\"a\": [1, 2]}", "json"),
            ("def f(x):\n    return x", "python"),
            ("fn main() {\n    println!(\"hi\");\n}", "rust"),
            ("const a = () => { console.log(1) }", "javascript"),
            ("const a: string = 'x'", "typescript"),
            ("<?php echo $a;", "php"),
            ("$user->name = 'x';", "php"),
            ("<div class=\"a\">x</div>", "html"),
            (".a { color: red; }", "css"),
            ("#include <iostream>\nint main() { std::cout << 1; }", "cpp"),
            ("#include <stdio.h>\nint main() { printf(\"x\"); }", "c"),
            ("sudo apt install mold && ls", "bash"),
            ("package main\nfunc main() { x := 1 }", "go"),
            ("Get-ChildItem -Path C:\\", "powershell"),
            ("name: app\nservices:\n  web: x", "yaml"),
            ("FROM ubuntu\nRUN ls", "dockerFile"),
        ] {
            assert_eq!(detect_code_language(code), Some(language), "{code}");
            assert!(code_language(language).is_some(), "{language}");
        }
        for text in [
            "test",
            "",
            "Hello there, see you at 5",
            "select one",
            "1 + 2",
            "[]",
            "let me know",
        ] {
            assert_eq!(detect_code_language(text), None, "{text}");
        }
    }

    #[test]
    fn ids_names_and_short_names_find_teams_languages() {
        assert_eq!(
            code_language("dockerfile").map(|l| l.id),
            Some("dockerFile")
        );
        assert_eq!(code_language("py").map(|l| l.name), Some("Python"));
        assert_eq!(code_language("SHELL").map(|l| l.name), Some("Bash"));
        assert_eq!(code_language("brainfuck"), None);
        assert!(ALIASES.iter().all(|(_, id)| code_language(id).is_some()));
    }
}
