# Dictate

Home › Voice › Dictate writes what you say at the caret. With the local models, speech is
recognized on your own computer and no audio leaves it; WordCraft never downloads a model by
itself. Only if you choose an online speech service is each phrase sent to that service. Press
Dictate again (or run `dictation.stop`) to finish; the phrase you were saying is still written down.
While the model is still loading, or when you press it a second time, Dictate stops at once.
Dictate keeps writing while WordCraft is in the background or minimized: each phrase goes in at
the caret of the active document as soon as it is recognized.

The microphone is cut into phrases at your pauses by a voice activity detector, and each phrase
is written by `dictation.write` as one undo step, with a space before it when it follows a word.
A phrase the document refuses (where editing is restricted, say) stops dictation and says why.

## Models

Dictate needs two models: a **recognizer** and a **voice detector**. Put them in the models
folder (each in its own folder, as below), or choose other places with `dictation.settings`.

The models folder is `WORDCRAFT_SPEECH_MODELS` when set, else `speech-models` in the profile
folder (`WORDCRAFT_PROFILE_DIR`) or the per-user data folder:

| System | Models folder |
|---|---|
| macOS | `~/Library/Application Support/WordCraft/speech-models` |
| Windows | `%APPDATA%\WordCraft\speech-models` |
| Linux, BSD | `$XDG_DATA_HOME/wordcraft/speech-models` (`~/.local/share/…`) |

| Kind or setting | Default folder or file | Model | Source | Licence |
|---|---|---|---|---|
| `kind: "whisper"` (the built-in "Whisper") | `whisper/` with `config.json`, `model.safetensors`, `tokenizer.json` | OpenAI Whisper, any size (`whisper-small` is a good start; `whisper-large-v3-turbo` is more accurate and needs more memory) | [huggingface.co/openai](https://huggingface.co/openai) | MIT ([openai/whisper](https://github.com/openai/whisper/blob/main/LICENSE)); some Hugging Face model cards say Apache-2.0 |
| `vad: "silero"` (default) | `silero-vad/silero_vad.onnx` | Silero VAD v5 | [snakers4/silero-vad](https://github.com/snakers4/silero-vad) `src/silero_vad/data/silero_vad.onnx` | MIT |
| `kind: "gigaam"` (the built-in "GigaAM") | `gigaam-v3-e2e-ctc/` with `config.json`, `pytorch_model.bin`, `tokenizer.model` | GigaAM v3 end-to-end CTC: Russian only, with punctuation; reads no `language` | [ai-sage/GigaAM-v3](https://huggingface.co/ai-sage/GigaAM-v3), branch `e2e_ctc` | MIT |
| `vad: "gigaam"` | `gigaam-vad/` with `vad_config.json`, `vad.safetensors` | GigaAM voice detector | [ai-sage/GigaAM-v4](https://huggingface.co/ai-sage/GigaAM-v4) | MIT |

GigaAM v4's recognizer (a new encoder design) is not supported yet; v3 is.

Whisper and GigaAM run on the GPU on a Mac (Metal) and on the CPU elsewhere; the voice detectors
run on the CPU.

## Choosing the model and microphone

The arrow under Dictate opens its options: your speech models, the microphone (the system's
default input or a named device) and Dictation Settings…. A change applies the next time Dictate
starts. While Dictate is on, its button is drawn in the theme's recording colour.

File › Options › Dictation lists the models. Add Model… and Edit set a model's name, its kind
(Whisper or GigaAM on this computer, or a speech service), a local model's folder (empty: its
default folder under the models folder) or a service's address, model name and key. The same page
picks the model in use, the pause detector, the microphone and the language.

## Speech services

A model of kind `api` sends each phrase, as a WAV file, to a service with the OpenAI-compatible
transcription API (`POST {location}/audio/transcriptions`). That covers OpenAI (`whisper-1`,
`gpt-4o-transcribe`), other online services that copy the API, and servers on this computer
(`http://localhost:…/v1`), which need no key.

The address must be `https://`, or `http://` to this computer only. The key is never saved in
the preferences: the Key field, or `dictation.apiKey {"model": "…", "key": "…"}`, keeps it in the
macOS login Keychain (service "WordCraft speech API", account the service's host); `"key": ""`
removes it, and without `key` the command only reports whether one is there. Or set
`WORDCRAFT_SPEECH_API_KEY` before starting WordCraft (on every system).

## Settings

`dictation.settings` changes them, as the Options page does:

```json
{"models": [{"name": "Whisper", "kind": "whisper"},
            {"name": "OpenAI", "kind": "api", "location": "https://api.openai.com/v1", "model": "gpt-4o-transcribe"},
            {"name": "Local server", "kind": "api", "location": "http://localhost:8000/v1", "model": "large-v3"}],
 "model": "OpenAI", "vad": "silero", "language": "auto", "modelsFolder": "/path/to/speech-models"}
```

`models` replaces the whole list (`null` restores Whisper and GigaAM); `model` names the one in
use, and removing it hands over to the first.
`language` is `auto` (Whisper detects it for each phrase) or a code such as `en` or `ru`.
`dictation.status` reports whether dictation is on, what it is doing (`loading`, `listening`,
`hearing`, `writing`, `stopping`, `off`), the last error and which model files are missing.

## Without the window

`tools.dictate {"path": "recording.wav", "language"?: "en"}` transcribes a WAV file (PCM or
float, any rate) and writes it at the caret, from the command line or an agent:

```sh
wordcraft-cli run --cmd 'tools.dictate={"path":"/abs/recording.wav"}' --save out.docx
```

An agent's path, and the model files, must be inside its automation read root. An agent can't
turn on the microphone or add or change a speech service's address: the person does those, so an
agent never chooses where the person's voice, or a key, is sent.

## Permissions

macOS asks once whether WordCraft may use the microphone (the packaged app carries
`NSMicrophoneUsageDescription` and the `com.apple.security.device.audio-input` entitlement).
If you said no, allow it in System Settings › Privacy & Security › Microphone.
