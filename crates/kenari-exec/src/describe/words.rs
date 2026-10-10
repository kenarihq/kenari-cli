//! The words around a plan, so a caller can print it in its own language. English is the
//! default; `kenari` passes the catalog of the person's language.

/// Templates use `{n}`, `{why}` and the like, filled by [`fill`]. Everything a plan quotes
/// from a harness module (a notice, a step, a description) is passed through as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Words {
    /// The first word of a line that makes a file.
    pub create: String,
    pub edit: String,
    pub unchanged: String,
    pub run: String,
    pub open: String,
    pub remove: String,
    pub undo: String,
    /// `{n}`, `{why}`: the line of an op that cannot be previewed.
    pub cannot_preview: String,
    /// `{n}`: the heading of the steps the person does by hand.
    pub do_this_yourself: String,
    /// `{text}`, `{what}`: plain-text copies in one directory said as one line.
    pub key_in_files: String,
    /// `{path}`, `{description}`: one plain-text copy.
    pub key_at: String,
    /// The label of an informational notice.
    pub note: String,
    pub warning: String,
    pub nothing_to_do: String,
    /// `{n}`, `{dir}`, `{pattern}`: many files in one directory as one line.
    pub files_under: String,
}

impl Default for Words {
    fn default() -> Words {
        let s = |text: &str| text.to_string();
        Words {
            create: s("Create"),
            edit: s("Edit"),
            unchanged: s("Already up to date:"),
            run: s("Run:"),
            open: s("Open:"),
            remove: s("Remove"),
            undo: s("Undo:"),
            cannot_preview: s("{n}. Cannot preview: {why}"),
            do_this_yourself: s("{n}. Do this yourself:"),
            key_in_files: s("Your key is stored in plain text in {text}{what}"),
            key_at: s("Your key is stored in plain text at {path}: {description}"),
            note: s("note"),
            warning: s("warning"),
            nothing_to_do: s("Nothing to do."),
            files_under: s("{n} files under {dir}, {pattern}"),
        }
    }
}

/// `template` with each `{name}` replaced by its value.
pub fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = template.to_string();
    for (name, value) in values {
        out = out.replace(&format!("{{{name}}}"), value);
    }
    out
}
