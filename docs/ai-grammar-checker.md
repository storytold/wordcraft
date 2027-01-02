# AI Grammar Checker

Review › Proofing › **AI Grammar Checker** asks an AI model you choose to look for mistakes in a paragraph, a chapter or the whole document. It lists each suggestion as a card in a pane. The model only suggests: nothing in the document changes until you accept a card, and an accepted fix is a tracked change.

It works beside Spelling & Grammar (F7), which uses dictionaries and rules and never leaves the computer. It is in the desktop app; the web app says so.

The checker is built in for now. It is meant to move to an app (plug-in) once WordCraft supports them.

## Setting it up

You need a model with an OpenAI-style address (`/v1/chat/completions` and `/v1/models`). Set it in the pane with **Change AI Server…**, or in File › Options › Models.

| Setting | What it does |
|---|---|
| Find | Lists the model servers running on this computer (Ollama, LM Studio, Jan, LiteLLM, KoboldCpp, vLLM, llama.cpp, Strata and others). It runs by itself when the saved server doesn't answer. |
| Use OpenRouter | Fills in OpenRouter's address. You need an account and an API key there. |
| Model address | Any other server. `http://` and `/v1` are added when left out. |
| Model | The server's own list; type to search it. Free OpenRouter models come first. Empty means the first model listed, on this computer only. |
| API key | For a server that needs one. Kept in the system's keychain, one per address. |

## Checking

1. Press **AI Grammar Checker**. The pane opens; no document text is sent yet.
2. Press **Paragraph**, **Chapter** or **Document**. The button's menu starts the same checks.
3. Cards appear as each part of the text comes back. **Stop** ends the check and keeps the cards so far.

- **Paragraph** is the one the caret is in.
- **Chapter** goes from the nearest heading above the caret to the next heading of the same or a higher level. On a title with only headings under it, it is the first chapter below.
- **Document** is the whole main text.

Tables, headers, footers, notes and text boxes aren't checked. Text you have deleted with Track Changes on isn't sent.

## The cards

Each card shows the kind of problem, the suggestion in its sentence, and a short reason. Only the words that change are marked: the ones that go are red and struck through, the ones that come in are green and bold.

| Action | What it does |
|---|---|
| Click the card, or Show | Selects the words in the document and scrolls to them |
| Accept | Puts the fix in as a tracked change. It is one Undo step, and Track Changes is left as it was. |
| Edit | Opens a box to change the suggested words; Accept then uses yours |
| Ignore | Drops the card |

Accept puts a fix only in the paragraph it was made for, or the same words typed again in its place. If those words have changed since the check, or WordCraft can't tell which paragraph it was, Accept does nothing and says so.

## Skills

A skill is the kind of check. Pick one from the button's menu.

| Skill | What it looks for |
|---|---|
| Spelling and Grammar Only (default) | Misspellings, wrong, missing or repeated words, clear grammar errors, wrong punctuation. It leaves style alone. |
| Corporate Communication | Jargon, buried requests and deadlines, unclear responsibility, tone |
| Clean Writing Style Skill | Copy editing for clear, direct sentences, in fiction or nonfiction. It leaves invented words and each character's way of talking alone. |
| Academic Writing | Overstated claims, chatty or vague wording, abbreviations, consistency |
| Plain Language | Hard words, long sentences, double negatives, unexplained terms |

All of them also report spelling, grammar and punctuation errors. To add your own, press **Add Skill…** in File › Options › Models and choose a Markdown or text file with your instructions, up to 40,000 characters. The file is read again for each check, so edits to it count right away.

The built-in instructions are in `crates/ui-egui/skills/`.

## What leaves the computer

- Document text and the skill's instructions go only to the address you set, and only when a check is started.
- When that address isn't on this computer, the pane and the Options page say so. They also say when it isn't encrypted (`http://`).
- Opening the pane or the Options page asks the address for its list of models. Find asks the ports listening on this computer. Neither sends any document text, and Find sends no key.
- The API key goes only to the address it was saved for, and only over `https` or to this computer. It is never in WordCraft's settings files.
- Only the person can change the address, the key or the skill files. A click or key sent by an automation client doesn't count.
- An agent connected to WordCraft can start a check with `ui.aiCheck`. The text still goes to the address the person set.

## Stop

With an `http://` server on this computer, Stop closes the connection, which tells the server that nobody is waiting for the answer. Whether it then stops generating is up to the server. With any other server (one elsewhere, or `https://`), Stop keeps the next part from being sent; the part already sent finishes there and may be charged.

## When something goes wrong

The pane says what happened and what to do:

| Problem | What WordCraft does |
|---|---|
| No server at the address | Says which address, and runs Find |
| The key isn't accepted | Says so |
| The model is busy or over its limit | Waits and tries again for about a minute, then says so. For a free model it adds that the key works. |
| The account is out of credit, or the server doesn't have the model | Names the model |
| The answer takes over five minutes | Suggests a smaller or faster model |
| An answer is cut off or can't be read | Asks once more, then says how many parts weren't checked |
| A suggestion doesn't match the text | Leaves it out and says how many |

## Commands

| Command | What it does |
|---|---|
| `ui.aiCheck` | `{"pane": true}` opens the pane; `{"scope": "paragraph"\|"chapter"\|"document"}` starts a check; `{"stop": true}`, `{"accept": id, "text"?}`, `{"ignore": id}` and `{"show": id}` act on it. Every call returns the state and the suggestions. |
| `ui.checkerSkill` | `{"skill"?}` picks a skill and lists them |

Details are in [control-protocol.md](control-protocol.md).

## Limits

- Suggestions are only as good as the model. Small models miss errors, suggest wrong fixes and lose the answer format more often.
- In testing on book chapters, Qwen 35B-A3B gave the best results. Qwen4 Max, a hosted model used with an API key, also worked well. So did Glimmer 1.5, though it ran slower. Other models may do better or worse on your text.
- Text goes in parts of about 3,000 bytes, so the model doesn't see a whole chapter at once and won't catch a contradiction between distant pages.
- There is no filter by kind of problem yet.
- The model's thinking level can't be set in WordCraft; set it in the server.
- It isn't available without a window: `wordcraft-cli` and the headless MCP server don't have it.

## How it works

The code is in `crates/ui-egui/src/ai_check.rs` and `ai_check/`:

- `text.rs`: which paragraphs a check covers, the parts they are sent in, and reading the model's answer. The answer is untrusted: a suggestion becomes a card only if its words are in its paragraph exactly once.
- `connection.rs`: the model list, the API key and the wording of errors. Requests use `craft-ai`; keys use `craft-suite-account` ([RFC-0025](https://github.com/storytold/craft-contrib/blob/main/rfcs/0025-suite-accounts-and-tokens.md)).
- `changes.rs`: which words of a suggestion differ.
- `halt.rs`: Stop.
- `servers.rs`: Find.
- `pane.rs`: the pane and the connection settings it shares with File › Options › Models (`models.rs`).
