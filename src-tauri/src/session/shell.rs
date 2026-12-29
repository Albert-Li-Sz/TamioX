use anyhow::{ensure, Result};

// Install a prompt hook only for this login. Keep existing prompt commands,
// escape literal percent signs, and never put control bytes from a directory
// name into the terminal's OSC stream. A leading space opts out of history in
// shells configured to ignore such commands.
const HOOK: &str = concat!(
    r#" test -n "$FISH_VERSION" && eval 'function __tamiox_cwd --on-event fish_prompt; "#,
    r#"string match -qr "[[:cntrl:]]" -- "$PWD"; or printf "\033]7;file://%s\007" (string replace -a % %25 -- "$PWD"); end' "#,
    r#"|| test -z "$BASH_VERSION$ZSH_VERSION" || eval '__tamiox_cwd() { local s=$?; "#,
    r#"case "$PWD" in *[[:cntrl:]]*) ;; *) printf "\033]7;file://%s\007" "${PWD//\%/%25}";; esac; return "$s"; }; "#,
    r#"if [ -n "$ZSH_VERSION" ]; then precmd_functions+=(__tamiox_cwd); "#,
    r#"else PROMPT_COMMAND="__tamiox_cwd${PROMPT_COMMAND:+;$PROMPT_COMMAND}"; fi'"#,
);

pub(super) fn with_directory(directory: Option<&str>, startup: String) -> Result<String> {
    let Some(directory) = directory else {
        return Ok(startup);
    };
    // Only an explicitly selected SFTP folder is accepted. Control characters
    // can edit or finish a line before the shell gets a chance to parse it.
    ensure!(
        directory.starts_with('/') && !directory.chars().any(char::is_control),
        "Choose an absolute directory without control characters."
    );
    // The snippet can change directories itself. Enter the folder selected
    // in Files last, on a fresh line, even if the snippet has no final Enter.
    let mut command = startup;
    if !command.is_empty() && !command.ends_with(['\r', '\n']) {
        command.push('\r');
    }
    command.push_str(" cd '");
    for ch in directory.chars() {
        // Fish interprets backslashes before another backslash or quote even
        // inside single quotes. Escape both outside the quoted string.
        if matches!(ch, '\'' | '\\') {
            command.push_str("'\\");
            command.push(ch);
            command.push('\'');
        } else {
            command.push(ch);
        }
    }
    command.push_str("'\r");
    Ok(command)
}

pub(super) fn input(integration: bool, startup: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    if integration {
        bytes.extend_from_slice(HOOK.as_bytes());
        bytes.push(b'\r');
    }
    // Treat each line like Enter in an interactive terminal, including
    // snippets pasted from Windows. A final newline already submits it.
    let mut previous = None;
    for byte in startup.bytes() {
        match byte {
            b'\n' if previous == Some(b'\r') => {}
            b'\n' => bytes.push(b'\r'),
            _ => bytes.push(byte),
        }
        previous = Some(byte);
    }
    if !bytes.is_empty() && bytes.last() != Some(&b'\r') {
        bytes.push(b'\r');
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_folder_follows_the_hook_and_snippet_on_its_own_line() {
        for ending in ["", "\r", "\n", "\r\n"] {
            let startup = format!("line1\r\nline2\ncd /startup{ending}");
            let code = with_directory(Some("/a b"), startup).unwrap();
            assert_eq!(
                input(true, &code),
                format!("{HOOK}\rline1\rline2\rcd /startup\r cd '/a b'\r").as_bytes()
            );
        }
        let folder_only = with_directory(Some("/a b"), String::new()).unwrap();
        assert_eq!(input(false, &folder_only), b" cd '/a b'\r");
        assert_eq!(input(false, "line1\nline2"), b"line1\rline2\r");
        assert_eq!(input(true, ""), format!("{HOOK}\r").as_bytes());
        assert!(input(false, "").is_empty());
    }

    #[test]
    fn unsafe_directories_cannot_edit_or_submit_the_prompt() {
        for folder in [
            "",
            ".",
            "../folder",
            "/a\rwhoami",
            "/\t",
            "/\0",
            "/\n",
            "/\x1b",
            "/\x7f",
        ] {
            assert!(with_directory(Some(folder), String::new()).is_err());
        }
        assert_eq!(with_directory(None, "hello".into()).unwrap(), "hello");
    }

    #[cfg(unix)]
    #[test]
    fn directory_is_a_single_literal_shell_argument() {
        let path = r#"/a b/报价%20\'\\'$(printf danger)`printf danger`;'|&"#;
        let command = with_directory(Some(path), String::new()).unwrap();
        let script = format!(
            "cd() {{ printf '%s:%s' \"$#\" \"$1\"; }}; {}",
            command.trim_end()
        );
        for shell in ["/bin/sh", "/bin/bash", "/bin/zsh"] {
            if !std::path::Path::new(shell).exists() {
                continue;
            }
            let output = std::process::Command::new(shell)
                .env_clear()
                .args(["-f", "-c", &script])
                .output()
                .unwrap();
            assert!(output.status.success(), "{shell}");
            assert_eq!(output.stdout, format!("1:{path}").as_bytes(), "{shell}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn hook_preserves_existing_prompts_and_escapes_osc_data() {
        for (shell, check) in [
            (
                "/bin/bash",
                r#"[ "$PROMPT_COMMAND" = "__tamiox_cwd;true" ]"#,
            ),
            (
                "/bin/zsh",
                r#"[ "${precmd_functions[*]}" = "kept __tamiox_cwd" ]"#,
            ),
        ] {
            if !std::path::Path::new(shell).exists() {
                continue;
            }
            let script = format!(
                r#"PROMPT_COMMAND=true
precmd_functions=(kept)
{HOOK}
{check} || exit 11
PWD='/a b%20'
__tamiox_cwd
PWD="$(printf '/bad\007control')"
__tamiox_cwd
"#
            );
            let output = std::process::Command::new(shell)
                .env_clear()
                .args(["-f", "-c", &script])
                .output()
                .unwrap();
            assert!(output.status.success(), "{shell}");
            assert_eq!(output.stdout, b"\x1b]7;file:///a b%2520\x07", "{shell}");
        }
    }
}
