# Embeddings from a local sidecar

A deployment that cannot reach a hosted embedding API can run the embedding
model next to CogniGraph and point the `openai` embedding provider at it.
Any server that answers the OpenAI `POST /v1/embeddings` request works; this
guide uses Hugging Face Text Embeddings Inference (TEI). Completions keep
their own endpoint and key: the sidecar never receives `OPENAI_API_KEY`.

## Settings

| Setting | Value |
|---|---|
| `COGNIGRAPH_EMBEDDING_PROVIDER` | `openai` |
| `COGNIGRAPH_EMBEDDING_BASE_URL` | The sidecar's base, ending before `/embeddings`, for example `http://127.0.0.1:8081/v1` |
| `COGNIGRAPH_EMBEDDING_MODEL` | The model the sidecar serves |
| `COGNIGRAPH_EMBEDDING_API_KEY` | Only if the sidecar checks a key; without it no `Authorization` header is sent |

The vector dimension is taken from the first response, so no dimension
setting is needed. The [configuration reference](configuration.md) lists the
checks made at startup: a malformed base URL stops the start, and so do the
two embedding endpoint settings with `gemini` or `ollama`, which would
ignore them.

At startup the server logs
`Embedding provider: OpenAI-compatible endpoint from COGNIGRAPH_EMBEDDING_BASE_URL`.

## Prepare on a connected machine

Fetch the TEI image and the model files once, then carry both across.
Pick a TEI release tag and keep it; the CPU images are tagged `cpu-<version>`.

```bash
docker pull ghcr.io/huggingface/text-embeddings-inference:cpu-<version>
docker save ghcr.io/huggingface/text-embeddings-inference:cpu-<version> -o tei.tar
git lfs install
git clone https://huggingface.co/<organisation>/<model> models/<model>
```

## Run offline

```bash
docker load -i tei.tar
```

```bash
docker run -d --name embeddings -p 127.0.0.1:8081:80 \
  -e HF_HUB_OFFLINE=1 -v "$PWD/models:/data:ro" \
  ghcr.io/huggingface/text-embeddings-inference:cpu-<version> \
  --model-id /data/<model>
```

Check that it answers before starting CogniGraph:

```bash
curl -s http://127.0.0.1:8081/v1/embeddings -H 'Content-Type: application/json' -d '{"model":"<model>","input":["ping"]}'
```

Then start CogniGraph with the settings above. In a compose file, put both
services on one network and use the service name in the base URL, for
example `http://embeddings/v1`; do not publish the sidecar's port beyond
the host.

## Changing the model

Vectors from different models do not compare. After switching the sidecar
to another model, re-embed every collection the provider filled
(documents, chunks and side views), as after any other provider change.
`COGNIGRAPH_EMBEDDING_INPUT_HINTS` adds a query instruction for Qwen3
embedding models served this way and leaves other models' text unchanged.

The published [embedding recall benchmark](../research/benchmarks/embedding-recall-2026-09-23.md)
includes IBM Granite Embedding R2 served through TEI.
