# Local Models

LaRuche is designed local-first, and specifically for the reality of local models: they
are slower, they misformat tool calls, and they have small contexts. The engine is built
around those constraints instead of pretending they do not exist.

## Supported providers

| Provider | Notes |
|---|---|
| **LaRuche local** (built-in llama.cpp) | No terminal, no address, no key: LaRuche starts and stops the engine itself for the GGUF files in its models folder. See below. |
| **Apple, on this Mac** (macOS 26 and newer) | Nothing to download at all: the model belongs to the system. No address, no key. See below. |
| llama.cpp (server mode, external) | A `llama-server` you run yourself. OpenAI-compatible endpoint. |
| Ollama | Works out of the box, also usable for embeddings. |
| Any OpenAI-compatible API | LM Studio, vLLM, TGI, OpenRouter, DeepSeek, etc. |
| Anthropic API | Native support for the Anthropic message format and tool calling. |

Providers are configured in **Settings > Models & Providers**, live, no restart. You can
define several and assign a different model per channel: a big cloud model for deep
missions, a small local one for Telegram quick replies, for example. Adding the built-in
engine changes nothing for an existing Ollama or external setup: it is one more provider
in the list, never a replacement chosen for you.

## Apple, on this Mac

On macOS 26 and newer, LaRuche can ask the model the system already carries, through the
framework Apple publishes for applications. The profile is created for you on a Mac, once,
and never re-imposed: delete it and it stays deleted.

Nothing is downloaded, nothing has to be started, no port is opened and no disk space is
used. The model belongs to the system and is shared with every application that asks for
it, so choosing it costs no memory that was not already spent. At rest the system takes
that memory back and returns it when a question arrives.

Three limits decide whether it suits a given job.

Its context is 8192 tokens, input and output together. For an agent loop that budget
covers the instructions, the tool descriptions, the history and the answer at once, so
long missions get trimmed. Short, bounded work fits comfortably: summarising, classifying,
compaction, a quick reply.

It writes text only. Its tools therefore travel in the system prompt, on the same text
rail the built-in engine uses, and never as the native `tools` array. Giving it both would
hand the model two contradictory conventions.

It reads text only. A mission carrying an image gets the same answer as a model without a
vision projector: the turn is replayed without the image rather than failing.

Embeddings stay on the engine LaRuche carries, because Apple exposes none.

If the model cannot answer, **Settings > Models & Providers** says which of three things is
in the way: Apple Intelligence turned off in System Settings, a Mac that cannot run it, or
a model still downloading.

## The built-in engine (LaRuche local)

LaRuche ships `llama-server` from [llama.cpp](https://github.com/ggml-org/llama.cpp),
pinned to one release (`b10988`, llama.cpp 0.4.1, see `scripts/moteurs/llama.cpp.lock`, sha256 verified),
and drives it as a companion process:

- **Where it comes from.** Next to the LaRuche executable (`moteurs/llama.cpp/<os-arch>/`
  in the release archive, `bin/moteurs/` in the desktop app), else
  `<profile>/moteurs/llama.cpp/`, else `llama-server` on the PATH (Homebrew, a package),
  else `LARUCHE_LLAMA_SERVER=/path/to/llama-server`. **Settings > Models & Providers >
  Local engine** shows which one is in use, its version against the pinned one, and the
  devices it sees (Metal, CUDA, Vulkan, CPU).
- **Development builds.** `scripts/moteurs/preparer_llama_cpp.sh` (or `.ps1`) downloads
  the pinned archive once, verifies it, and keeps only the server and its libraries under
  `laruche/moteurs/`. The launchers call it the first time. Nothing is downloaded at
  each start.
- **What is shipped per platform.** macOS arm64 and x86_64 (Metal / Accelerate), Linux
  x86_64 (CPU), Windows x86_64 (CPU). A Vulkan build for Windows is listed in the lock
  file (`windows-x86_64-vulkan`); prepare it into `<profile>/moteurs/llama.cpp/` to use
  your GPU. CUDA builds are not shipped: put one in the profile folder or on the PATH.
  The engine card says "CPU only" when the build lists no GPU device, so nothing
  promises acceleration the package does not contain.
- **Lifecycle.** One process per role (chat, embeddings), on loopback only, started on
  demand or at boot for the memory, verified on `/health` before "ready", stopped with
  the node, restarted at most three times in ten minutes after a crash, never left
  behind (a leftover of a killed node is cleaned at the next start; a server you started
  yourself is never touched). Logs: `<profile>/moteurs/logs/llama-<role>.log`, capped.

### Model files

**Settings > Local models** lists the GGUF files of `<profile>/models/` (`LARUCHE_DATA_DIR`
is honoured): name, size, quantization, architecture, context, dimensions, role read from
the file's header (chat, embeddings, vision projector), never guessed from the name, and
the state (available, being copied, downloading, unusable, missing).

- **Download** from the catalog (popular models known to work with the shipped engine,
  from Nomic Embed and BGE-M3 to Qwen3, Gemma 3 / 3n, Ornith 9B, GPT-OSS 20B and Mistral
  Small; each entry offers its quantizations, Q4 to Q8, and the size is shown before you
  pick; size and sha256 come from Hugging Face and are verified) or from a direct URL (checked
  to be a GGUF; authenticated only if you give a sha256). Downloads resume after an
  interruption or a restart, can be cancelled, and never overwrite a file.
- **Import** a file already on the machine: copied into the folder (validated first)
  or referenced in place. The original is never moved or deleted.
- **Drop** a `.gguf` straight into the folder: it appears within seconds, as "being
  copied" until its size settles.
- **Delete** removes only files inside the folder; a referenced file is merely
  forgotten. A projector used by another model is protected unless you insist.

### Chat and embeddings, chosen separately

- **Embeddings** (the memory): Settings > Models & Providers > Memory embeddings, mode
  *LaRuche local*, pick a GGUF (or click *Use for memory embeddings* on a model card).
  The first start proposes the light Nomic Embed (139 MB) in one click; a chat model is
  a separate decision, never required for the memory. Changing models rebuilds the
  memory's vectors in the background; texts are kept and keyword search stays available
  meanwhile (progress on the Memory page).
- **Chat**: the "LaRuche local" profile lists the chat-capable files of the folder.
  Select one in the model picker like any other model. It is served through the same
  path as every OpenAI-compatible provider: streaming, cancellation, tools, images.
  Not every GGUF can act as an agent: tool calls need a model trained for them (Qwen3,
  Gemma 3...) and a context of at least 16k; the default is the model's own context
  capped at 32k.
- **Engine settings per model** (on each card): context, acceleration (`auto`, `all`,
  CPU), threads, batch, KV cache types, flash attention, and expert options passed to
  `llama-server` as a plain argument list (address, port, model, key and log file are
  managed by LaRuche and refused). A memory estimate is shown, as an estimate.
  Generation settings (temperature...) are per request, in Settings > Generation.
- **Loading**: the chat engine loads when the node starts and whenever you pick a local
  model, so the first message does not wait for it (an idle unload, if you set one,
  still applies).
- **Latency between turns**: the first message of a conversation reads the whole agent
  prompt (about 6 000 tokens with the built-in engine, which receives its tools as
  compact text signatures rather than JSON schemas); that is the wait you see before the first
  answer, and it is prompt reading, not thinking. The engine is started with two slots
  and a unified KV cache, and the prompt prefix is kept stable within a conversation (the
  tools given to the model only grow at the tail of the list, the tool and skills
  catalogs never change), so `llama-server` reuses its cache afterwards: the next turns
  evaluate only the new tail (measured: about 400 tokens, one second, instead of
  12 000 tokens). Side requests (memory consolidation, titles) take the other slot and
  do not evict the conversation. A turn that brings a new tool into the conversation
  re-reads the tool schemas that follow it, once.
- **Unload after idle** (Settings > Models & Providers > built-in engine): off by
  default, the chat engine stays loaded; set a number of minutes to free the memory
  when no conversation uses it (the next message reloads it, which takes a few seconds).

### Vision (mmproj)

A vision model is two files: the model and its multimodal projector. The catalog pairs
download together and are linked automatically; a projector dropped by hand is offered
in the *Vision* picker of each chat model, as "not verified" until *Test the pair* loads
both files in the engine. With a verified pair, images sent in the chat reach the model.
Without a projector, sending an image says so instead of failing silently. Audio and
video are not supported through this path.

### Troubleshooting

- *No llama-server found*: install llama.cpp, run the preparation script, or set
  `LARUCHE_LLAMA_SERVER`. Then *Look again* in the engine card.
- *Model not supported by this engine build*: a file made for another version (or an
  Ollama blob converted differently) - the engine log (the *Log* button) has the
  exact message. Ollama's own blobs are not always loadable by upstream llama.cpp.
- *Not enough memory*: lower the context in the model's engine settings, pick a smaller
  quantization, or set acceleration to CPU.
- *Semantic search unavailable*: the Memory page says why (engine starting, loading,
  stopped by you, refused). Memories are saved either way; keyword search always works.

## Tool calling with imperfect models

The engine uses native tool calling when the provider supports it, and falls back to
tolerant text parsing when the model emits tool calls as text. Every tool call is
validated client-side against the tool's JSON Schema before execution; invalid arguments
are returned to the model as a corrective message it can act on, instead of crashing the
run. See [Butinage Engine](Butinage-Engine).

In practice this means 7B-class models can drive real multi-step tool work.

## Embeddings

Semantic memory recall needs an embedding model. Three ways, chosen in **Settings >
Models & Providers > Memory embeddings**:

- **LaRuche local**: a GGUF on the built-in engine (recommended: Nomic Embed, 139 MB).
- **Ollama**: `ollama pull nomic-embed-text`, then pick it (the *List* button shows the
  server's models).
- **An OpenAI-compatible server** (`/v1/embeddings`): an external `llama-server
  --embeddings`, LM Studio...

The saved setting wins; without one, the launchers' `LARUCHE_EMBED_URL` /
`LARUCHE_EMBED_MODEL` apply; without those, the local Ollama default. The Memory page
shows the real state: how many memories carry a vector for the current model, and
whether the service answers right now (a fully vectorized memory with a stopped engine
still cannot search a new question by meaning).

Vectors are tagged with the model that produced them (name, dimension, and the file's
or the Ollama tag's digest). Changing models isolates the old vectors and rebuilds in
the background, in bounded batches, resuming after a restart or an outage; nothing is
rebuilt when only the address changes. Without embeddings, recall falls back to
full-text search only. Everything still works; recall is just less clever about
synonyms and phrasing.

## Context size

Set the context window per provider in Settings so the gauge (the engine's token
accountant) can budget correctly. When a run approaches the limit, the engine performs
an escale: an LLM-driven compaction that summarizes the conversation so far and
continues with the summary. Long missions survive small contexts this way.

## Practical picks

- **Small and fast (8 to 12 GB VRAM)**: a 7B/8B instruct model in llama.cpp. Good for
  chat, Telegram, watchers with `llm_check` leaves.
- **Balanced (16 to 24 GB)**: a 12B to 32B model. Comfortable for real agentic missions.
- **Hybrid**: local model as default plus a cloud key for the heavy channels. The
  secrets vault keeps the key out of the model's sight ([Secrets](Secrets)).
