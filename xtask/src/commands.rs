//! Generate the command reference from the same registry a script sees.

use std::collections::BTreeMap;
use std::path::Path;

#[derive(serde::Deserialize)]
struct Command {
    id: String,
    label: String,
    params: String,
    mutates: bool,
}

pub fn run(root: &Path) -> Result<(), String> {
    let output = crate::cargo()
        .args(["run", "-q", "-p", "wordcraft-cli", "--", "commands", "--json"])
        .output()
        .map_err(|e| format!("cargo run wordcraft-cli: {e}"))?;
    if !output.status.success() {
        return Err(format!("wordcraft-cli commands failed:\n{}", String::from_utf8_lossy(&output.stderr)));
    }
    let commands = serde_json::from_slice(&output.stdout).map_err(|e| format!("wordcraft-cli commands --json: {e}"))?;
    let reference = markdown(commands)?;
    let path = root.join("docs/commands.md");
    std::fs::write(&path, reference).map_err(|e| format!("{}: {e}", path.display()))?;
    println!("wrote {}", path.display());
    Ok(())
}

// Pipes split GitHub tables even inside code spans. Parameter descriptions also
// quote field names with backticks, so use a longer delimiter around the cell.
fn code(text: &str) -> String {
    let ticks = text.split(|c| c != '`').map(str::len).max().unwrap_or_default();
    let fence = "`".repeat(ticks + 1);
    let text = text.lines().collect::<Vec<_>>().join(" ").replace('|', "\\|");
    let pad = if text.starts_with('`') || text.ends_with('`') { " " } else { "" };
    format!("{fence}{pad}{text}{pad}{fence}")
}

fn markdown(mut commands: Vec<Command>) -> Result<String, String> {
    if commands.is_empty() {
        return Err("the command registry is empty".into());
    }
    commands.sort_by(|a, b| a.id.cmp(&b.id));
    if let Some(pair) = commands.windows(2).find(|pair| pair[0].id == pair[1].id) {
        return Err(format!("duplicate command id {}", pair[0].id));
    }
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for command in &commands {
        let group = command.id.split_once('.').map_or("Other", |(prefix, _)| prefix);
        groups.entry(group).or_default().push(command);
    }
    let mut md = String::from(
        r#"# WordCraft command reference

Use the command ID in a [command-line script](mcp.md#scripts-from-the-command-line)
or with the [MCP tools](mcp.md#tools). This example types a line in a blank document
and saves it as a DOCX file.

```sh
wordcraft-cli run --cmd 'text.insert={"text":"First draft"}' --save draft.docx
```

The **Parameters** column describes the arguments. It uses shorthand such as
`number` for a value and `?` for an optional key. Supply actual JSON values in a script.
The **Mutates** column shows whether a command can edit the document according to the registry.
A command marked **no** can still change the selection, change the view or write a file.
Availability depends on the document and selection.

Run `wordcraft-cli commands --json` for the registry in your build, including default
shortcuts and menu locations. To regenerate this file, run `cargo xtask commands`.

"#,
    );
    let links: Vec<_> = groups.keys().map(|name| format!("[{name}](#{})", name.to_ascii_lowercase())).collect();
    md.push_str(&links.join(" · "));
    md.push('\n');
    for (name, group) in groups {
        md += &format!("\n## {name}\n\n| Command | Action | Mutates | Parameters |\n|---|---|---|---|\n");
        for command in group {
            let action = command.label.replace('|', "\\|");
            let mutates = if command.mutates { "yes" } else { "no" };
            md += &format!("| {} | {action} | {mutates} | {} |\n", code(&command.id), code(&command.params));
        }
    }
    Ok(md)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_order_does_not_change_the_reference_and_choices_stay_in_one_cell() {
        let command = |id: &str| Command { id: id.into(), label: "Set".into(), params: "`value` takes\nleft|right".into(), mutates: true };
        let a = markdown(vec![command("format.set"), command("edit.find"), command("format.clear")]).unwrap();
        let b = markdown(vec![command("format.clear"), command("format.set"), command("edit.find")]).unwrap();
        assert_eq!(a, b);
        assert!(a.lines().any(|line| line.contains("`format.set`") && line.ends_with(r"`` `value` takes left\|right `` |")));
    }
}
