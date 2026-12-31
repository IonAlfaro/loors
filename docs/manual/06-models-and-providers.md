# 6. Models and providers

## Local models with `llama.cpp`

- **Runtime**: one-click install with GPU detection (**CUDA**, **Vulkan**, **Metal**, **CPU**; `rocm` is accepted on the CLI), or point Loors at your own `llama-server` binary (**Settings → Local engine**).
- **Models**: browse Hugging Face (trending, most downloaded, most liked, newest) and download the quantization that fits your hardware; models downloaded by LM Studio are detected. In a workflow, a `local_model` node's `modelPath` is the GGUF file.
- **Tuning**: context size (0 = auto from RAM), KV cache, GPU layers, temperature, compaction per model; load and unload progress is shown in VRAM.
- Runtimes already loaded are reused when the slot layout fits, instead of reloading the model.

## Reasoning effort

Nodes that call a model (agent, custom, judge, dispatcher, swarm workers) and the chats have a thinking level: Off, Minimal, Low, Medium, High, Extra high or Max. A node without one uses Medium. A local model offers the levels its own chat template defines, and the selectors list only those; a level the model lacks runs on the closest one it offers (the lower one on a tie), and the node's field says so. Qwen4, for example, defines Low, High and Extra high, so Medium runs on Low. Cloud models receive the level as it is. Claude models from 5.5 on, except Haiku, and every Fable always reason: with Off they run on Low, their least.

## Several models at once

Loors runs one local model at a time. The agent chat, the workflow designer and any number of harnesses share it: requests for the same model with the same load settings run on the one runtime together (it is always started with automatic slots and a shared context window, so concurrent requests are admitted only while the context has room). A request for another local model, or for the same one with different load settings, waits until the requests in progress finish, and the model is then swapped; nothing is refused. Cloud models never wait for the local runtime, so the chat on a cloud model and a harness on a local one (or the other way round) run side by side.

The rail shows what is in use. The memory icon is the local model: its popover lists who uses it (chat, harness or designer, by name) and who is waiting for its turn with another model, with a count on the icon. The cloud icon appears while cloud models are in use and lists each one with its provider and who uses it; a cloud model stays listed for 20 seconds after its last request.

## Cloud and local APIs

Streaming support for OpenAI, Anthropic (extended thinking, tool use), Google Gemini, GitHub Models / Copilot, OpenRouter, OpenCode, LM Studio (`:1234`), Ollama (`:11434`), DeepSeek, Qwen, Mistral, xAI, Groq, Moonshot, Z.ai, Together, Fireworks, Cerebras and any OpenAI- or Anthropic-compatible endpoint. Configure in **Settings → Providers**; keys may be `${ENV_VAR}`. Provider environment variables (`OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `GEMINI_API_KEY`, `OPENROUTER_API_KEY`…) are detected when no key is saved.

**ChatGPT (your plan)** uses a ChatGPT Plus or Pro subscription instead of an API key, through OpenAI's [Sign in with ChatGPT](https://developers.openai.com/siwc/token-sharing-open-source). In **Settings → Providers → ChatGPT (your plan)**, choose *Sign in with ChatGPT*: the browser opens OpenAI's sign-in page, and after you allow plan usage Loors loads the models your account may use. The first sign-in registers Loors with OpenAI for that account and computer, with nothing to set up by hand. Requests count against your plan: the weekly share you give Loors (set it at [chatgpt.com/settings/usage](https://chatgpt.com/settings/usage)) and, on Plus, the shared five-hour window. When a limit is reached the request stops with a message (it is not retried or paid any other way). The sign-in is kept in the system credential store and renewed automatically; *Sign out* revokes it at OpenAI, and you can also disconnect Loors in ChatGPT under Settings → Security and login. Limits of the plan route: no temperature or output-length settings, no embeddings, and OpenAI's hosted tools (file search, code interpreter, image generation) are not available; Loors' own tools work as usual.

In a workflow or on the CLI, a cloud model is written `cloud::<provider>::<model>` (for example `cloud::openai::gpt-4o-mini`); `LOORS_MODEL` sets the CLI default.

## Rate limits and fallback

A cloud call that receives HTTP 429 waits (the provider's `Retry-After`, otherwise 2 s then 4 s, at most 30 s) and retries up to twice. If the provider keeps limiting, errors with 5xx or is unreachable, the models in `LOORS_MODEL_FALLBACKS` are tried in order:

```text
LOORS_MODEL_FALLBACKS="cloud::a::big>cloud::b::backup;cloud::b::small>cloud::local::x"
```

Nothing is retried once the first token has been delivered, and authentication, bad-request and policy errors are never hidden behind another model. Each fallback goes through the personal-data policy of its own provider; usage and budgets count for the model that answered.

## Personal-data redaction

`LOORS_PII_POLICY` filters what leaves for a cloud provider. Local models and loopback providers are never filtered; `LOORS_PII_ALLOW_PROVIDERS=id1,id2` exempts trusted providers.

| Policy | Effect |
| :--- | :--- |
| `tokenize` | Replaces each value with a placeholder (`<IBAN_1>`) and restores the original in the answer and tool arguments |
| `mask` | Replaces with `<IBAN>`; no restore |
| `block` | Refuses the call if any value is found |
| `off` | No filtering |

`LOORS_PII_CATEGORIES` selects `IBAN,CARD,ES_NIE,ES_DNI,EMAIL,PHONE`. Detection is deterministic and checksum-validated (IBAN mod-97, Luhn, DNI/NIE letters). It cannot see inside images, and free-text names and addresses are not detected. An invalid policy value blocks cloud calls rather than silently allowing them.

## Structured output

An `agent`, `llm_judge` or Prompt-mode custom node with `outputSchema` (JSON Schema as text) appends the schema to the prompt, extracts the JSON from the answer (bare, fenced or inside prose) and validates it. On a mismatch the model sees the exact problems (`$.lines[1]: missing required property 'qty'`) and is asked to correct it up to `schemaRepairAttempts` times (default 2, max 5; each attempt counts against call limits and budgets). A valid answer leaves the node as compact JSON; one that never fits takes the `error` branch. Supported keywords: `type`, `enum`, `const`, `properties`, `required`, `additionalProperties: false`, `items`, `minItems`, `maxItems`, `minLength`, `maxLength`, `minimum`, `maximum`, `anyOf`, `oneOf`; others are ignored.

## Usage, cost and budgets

Every model call records node, model, tokens and an *estimated* cost (reference list prices; local and unknown models count as $0; text that Claude reads from its prompt cache is counted at the full price, so the real cost of a long conversation is lower). See [chapter 11](11-testing-and-operations.md#usage-cost-and-budgets).

## Vision

A model node with `imagePath` sends one image per call. To read scanned PDFs, render their pages first ([chapter 10](10-documents-and-data.md#pdf-pages-as-images)).
