//! Line prompts for the interactive flows, behind a trait so tests can script the
//! answers. Port of `src/prompt.js` (`ask`, `pickNumber`, `askYesNo`) in the Node CLI;
//! the hidden key prompt lives in `kenari_core::login`.

use std::io::{BufRead, Write};

use kenari_core::redact::redact;
use kenari_core::{Error, Result};

use crate::i18n::t;

/// Where answers come from.
pub trait Prompt {
    /// Print `question` (no newline added), read one line, return it trimmed. A closed
    /// input is an error, so an abandoned prompt fails loudly instead of looping or
    /// silently taking every default.
    fn ask(&mut self, question: &str) -> Result<String>;

    /// A line of output that is not a question.
    fn say(&mut self, line: &str);
}

/// Standard input and output.
pub struct Stdio;

impl Prompt for Stdio {
    fn ask(&mut self, question: &str) -> Result<String> {
        let mut out = std::io::stdout();
        let _ = write!(out, "{}", redact(question));
        let _ = out.flush();
        let mut line = String::new();
        let n = std::io::stdin()
            .lock()
            .read_line(&mut line)
            .map_err(|e| Error::msg(t!("prompt.read_failed", why = e)))?;
        if n == 0 {
            return Err(Error::msg(t!("prompt.input_closed")));
        }
        Ok(line.trim().to_string())
    }

    fn say(&mut self, line: &str) {
        let _ = writeln!(std::io::stdout(), "{}", redact(line));
    }
}

/// Standard input and standard error, for launch-time prompts that must never touch stdout.
pub struct StderrPrompt;

impl Prompt for StderrPrompt {
    fn ask(&mut self, question: &str) -> Result<String> {
        let mut err = std::io::stderr();
        let _ = write!(err, "{}", redact(question));
        let _ = err.flush();
        let mut line = String::new();
        let n = std::io::stdin()
            .lock()
            .read_line(&mut line)
            .map_err(|e| Error::msg(t!("prompt.read_failed", why = e)))?;
        if n == 0 {
            return Err(Error::msg(t!("prompt.input_closed")));
        }
        Ok(line.trim().to_string())
    }

    fn say(&mut self, line: &str) {
        let _ = writeln!(std::io::stderr(), "{}", redact(line));
    }
}

/// Numbered list, default on Enter.
pub fn pick_number(
    prompt: &mut dyn Prompt,
    title: &str,
    items: &[String],
    default_index: usize,
) -> Result<usize> {
    prompt.say(title);
    for (i, item) in items.iter().enumerate() {
        prompt.say(&format!("  {:>2}) {item}", i + 1));
    }
    loop {
        let answer = prompt.ask(&format!(
            "{} ",
            t!("prompt.pick", default = default_index + 1)
        ))?;
        if answer.is_empty() {
            return Ok(default_index);
        }
        match answer.parse::<usize>() {
            Ok(n) if (1..=items.len()).contains(&n) => return Ok(n - 1),
            _ => prompt.say(&t!("prompt.enter_number", max = items.len())),
        }
    }
}

pub fn ask_yes_no(prompt: &mut dyn Prompt, question: &str, default: bool) -> Result<bool> {
    let hint = if default {
        t!("prompt.yes_no.default_yes")
    } else {
        t!("prompt.yes_no.default_no")
    };
    let answer = prompt.ask(&format!("{question} {hint}: "))?;
    if answer.is_empty() {
        return Ok(default);
    }
    // "ya" is the Indonesian yes; it is accepted in either language.
    Ok(matches!(
        answer.to_ascii_lowercase().as_str(),
        "y" | "yes" | "ya"
    ))
}

/// Answers from a script, and everything printed, for tests.
#[cfg(test)]
pub struct Scripted {
    answers: std::collections::VecDeque<String>,
    pub transcript: Vec<String>,
}

#[cfg(test)]
impl Scripted {
    pub fn new(answers: &[&str]) -> Scripted {
        Scripted {
            answers: answers.iter().map(|a| a.to_string()).collect(),
            transcript: Vec::new(),
        }
    }

    pub fn left(&self) -> usize {
        self.answers.len()
    }
}

#[cfg(test)]
impl Prompt for Scripted {
    fn ask(&mut self, question: &str) -> Result<String> {
        self.transcript.push(question.to_string());
        self.answers
            .pop_front()
            .ok_or_else(|| Error::msg(format!("the test script ran out at: {question}")))
    }

    fn say(&mut self, line: &str) {
        self.transcript.push(line.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items() -> Vec<String> {
        vec!["a".into(), "b".into(), "c".into()]
    }

    #[test]
    fn enter_takes_the_default_and_a_number_picks() {
        let mut p = Scripted::new(&["", "2"]);
        assert_eq!(pick_number(&mut p, "t", &items(), 2).unwrap(), 2);
        assert_eq!(pick_number(&mut p, "t", &items(), 2).unwrap(), 1);
    }

    #[test]
    fn a_bad_answer_is_asked_again() {
        let mut p = Scripted::new(&["0", "9", "x", "3"]);
        assert_eq!(pick_number(&mut p, "t", &items(), 0).unwrap(), 2);
        assert_eq!(
            p.transcript
                .iter()
                .filter(|l| l.contains("enter a number 1-3"))
                .count(),
            3
        );
    }

    #[test]
    fn yes_no_follows_the_default_and_accepts_both_spellings() {
        let mut p = Scripted::new(&["", "", "y", "YES", "n", "nope"]);
        assert!(ask_yes_no(&mut p, "q", true).unwrap());
        assert!(!ask_yes_no(&mut p, "q", false).unwrap());
        assert!(ask_yes_no(&mut p, "q", false).unwrap());
        assert!(ask_yes_no(&mut p, "q", false).unwrap());
        assert!(!ask_yes_no(&mut p, "q", true).unwrap());
        assert!(!ask_yes_no(&mut p, "q", true).unwrap());
    }

    #[test]
    fn an_exhausted_input_is_an_error_not_a_default() {
        let mut p = Scripted::new(&[]);
        assert!(pick_number(&mut p, "t", &items(), 0).is_err());
    }
}
