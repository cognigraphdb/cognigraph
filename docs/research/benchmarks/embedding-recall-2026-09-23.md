# Embedding recall with side views, five models, five languages

**Date:** 2026-09-23
Amends the July recall evaluation.
**Updated:** 2026-12-08 with more models, `parent_hits` modes, Qwen3 query
hints and smaller OpenAI vectors; see [December 2026 additions](#december-2026-additions).
2026-12-09 with the BM25 evidence weight that hybrid search uses by default
since v2.9.26, and Gemini query hints; see
[Evidence-weighted hybrid search and Gemini hints](#evidence-weighted-hybrid-search-and-gemini-hints).
**Verdict up front (September runs, chunks counted with `parent_hits: sum`):**
Gemini `gemini-embedding-2` retrieved best in every language and every
configuration. OpenAI `text-embedding-3-large` was second and
`text-embedding-3-small` a distant fourth of five. Gemini lost little when
queries were not in English. Side views helped much less than the July
evaluation reported.

**December runs, under the default `best`:** Gemini still retrieved best in
every language. Qwen3-Embedding 8B with query hints was second in vector-only
search in every language, ahead of `text-embedding-3-large`, and level with it
in hybrid search with side views. `text-embedding-3-small` ranked fourth to
eighth of ten in vector-only search and fifth to seventh in hybrid search.

## Setup

- **Corpus:** 200 current DailyMed prescription labels from the local pilot
  corpus (catalog snapshot of July 10, 2026). They were chosen by SHA-256
  rank of a fixed seed and Set ID, one label per distinct first title word,
  each with an indications section of at least 200 characters. Labels were
  split by section into 4,084 chunks of at most 2,000 characters.
- **Queries:** 100 target labels, one lay query each, without drug, brand,
  ingredient or labeler names. A leak check rejects any word that starts with
  a name token, ignoring case and accents. The queries were written by Claude
  from each label's indications excerpt and title. Each query was then
  translated into European Portuguese, Spanish, German and French, giving
  500 queries in all. The labels stay in English, so non-English queries
  measure cross-lingual retrieval.
- **Side views:** generated once with `gpt-5.6-luna`, 10 per label, 2,000 in
  total, and frozen. Every embedder embedded the same side-view questions.
- **Path:** the product's own `POST /api/search/hybrid` on a fresh 2.7.38
  Enterprise release server per embedder. Reciprocal rank fusion (RRF)
  combines BM25 over the labels, chunk vectors (collapsed to their label),
  and side-view vectors (collapsed to their label). The similarity threshold
  was disabled, the limit was 10 and the query cache was off.
- **Configurations:** BM25 only; vector only; vector plus side views; hybrid
  (BM25 plus vector); hybrid plus side views at weight 0.5 (the default) and
  at 0.35.
- **Embedders:** OpenAI `text-embedding-3-small` and `text-embedding-3-large`,
  Gemini `gemini-embedding-2`, and through Ollama `qwen3-embedding:8b`
  (Q4_K_M) and `bge-m3`. All used provider defaults, with no dimension
  reduction and no task type or query instruction. CogniGraph could not send
  those in September; the December additions measure both.
- **Metrics:** MRR@10, recall@1, recall@5 and recall@10 against the single
  target label. Intervals are 95% bootstrap intervals over queries. Model
  differences are paired, on the same queries.
- **Harness:** [`embedding-recall-benchmark.ts`](../../verification/harnesses/embedding-recall-benchmark.ts),
  with a provider-free `preflight` mode. These results were produced with its
  earlier Python version; the Bun harness writes the same report, byte for
  byte, from the same results.

## Results

MRR@10 with side views, at the default hybrid weights:

| Embedder | EN | PT | ES | DE | FR |
|---|---:|---:|---:|---:|---:|
| Gemini `gemini-embedding-2` | 0.881 | 0.846 | 0.854 | 0.853 | 0.873 |
| OpenAI `text-embedding-3-large` | 0.793 | 0.752 | 0.752 | 0.783 | 0.777 |
| Qwen3-Embedding 8B (Ollama, Q4_K_M) | 0.730 | 0.691 | 0.710 | 0.733 | 0.716 |
| OpenAI `text-embedding-3-small` | 0.668 | 0.601 | 0.659 | 0.566 | 0.611 |
| BGE-M3 (Ollama) | 0.543 | 0.524 | 0.480 | 0.416 | 0.471 |

Recall@1 in the same configuration:

| Embedder | EN | PT | ES | DE | FR |
|---|---:|---:|---:|---:|---:|
| Gemini `gemini-embedding-2` | 0.80 | 0.75 | 0.75 | 0.76 | 0.79 |
| OpenAI `text-embedding-3-large` | 0.66 | 0.59 | 0.59 | 0.65 | 0.63 |
| Qwen3-Embedding 8B | 0.59 | 0.53 | 0.55 | 0.60 | 0.58 |
| OpenAI `text-embedding-3-small` | 0.48 | 0.43 | 0.48 | 0.36 | 0.42 |
| BGE-M3 | 0.37 | 0.37 | 0.33 | 0.27 | 0.29 |

Gemini put the target in the top 5 for 98 to 99 of 100 queries in every
language. OpenAI large did so for 95 to 98, Qwen3 for 88 to 96, OpenAI small
for 85 to 94 and BGE-M3 for 62 to 75.

English MRR@10 by configuration:

| Embedder | BM25 | Vector | Vector + side views | Hybrid | Hybrid + side views | Hybrid + side views at 0.35 |
|---|---:|---:|---:|---:|---:|---:|
| Gemini | 0.667 | 0.848 | 0.880 | 0.848 | 0.881 | 0.872 |
| OpenAI large | 0.667 | 0.772 | 0.793 | 0.765 | 0.793 | 0.789 |
| Qwen3 8B | 0.667 | 0.526 | 0.725 | 0.614 | 0.730 | 0.724 |
| OpenAI small | 0.667 | 0.654 | 0.659 | 0.670 | 0.668 | 0.668 |
| BGE-M3 | 0.667 | 0.535 | 0.516 | 0.553 | 0.543 | 0.551 |

## Findings

1. **Gemini is best, and the margin is real.** Against Gemini on the same
   queries (hybrid with side views), every other model is behind in every
   language, and every paired 95% interval excludes zero:

   | Model | MRR@10 behind Gemini |
   |---|---|
   | OpenAI large | 0.07 to 0.10 |
   | Qwen3 8B | 0.12 to 0.16 |
   | OpenAI small | 0.20 to 0.29 |
   | BGE-M3 | 0.32 to 0.44 |
2. **Cross-lingual loss is small for the strong models.** From English to
   the lowest other language, Gemini loses 0.035 MRR and OpenAI large 0.041.
   OpenAI small loses 0.10 (German). BGE-M3, a multilingual model, is weakest
   in every language here.
3. **Side views help modestly.** The paired lift from adding side views to
   hybrid search was +0.01 to +0.05 MRR for Gemini and OpenAI large. Many
   intervals include zero; the positive ones are Gemini in English, and
   OpenAI large in German, French and Portuguese. For OpenAI small and BGE-M3
   the lift was indistinguishable from zero.
   - **Qwen3 is the exception.** Side views lifted it by +0.12 in English
     (interval +0.05 to +0.18) and +0.10 in French.
   - **Why Qwen3 benefits.** Its query-to-chunk retrieval is weak (0.526 in
     English), but query-to-question matching works. This is consistent with
     a model that expects a query instruction CogniGraph does not send. The
     model card puts that effect at only 1 to 5%, so quantization or the
     Ollama runtime may also contribute.
4. **Hybrid fusion does not add BM25's strength.** BM25 alone reaches 0.667
   in English. Hybrid search equals vector-only for Gemini and falls below
   BM25 alone for BGE-M3 (0.553). This is consistent with the vector leg
   adding one RRF contribution per matching chunk, so it outvotes BM25's
   single contribution per label.
5. **Weight 0.35 makes no difference.** The July suggestion does not hold
   here: across all 25 model and language pairs, 0.35 differed from 0.5 by
   at most 0.018 MRR, higher in 11 pairs and lower in 14.

## Comparison with July 2026

The July evaluation (130 labels, 1,300 side views, 30 queries) reported
Gemini vector-only MRR rising from 0.538 to 0.703 with side views, and
recall@5 from 63% to 93%. Its script, queries and side views are not
preserved, so it cannot be re-run, and the numbers are not comparable. Here
Gemini's vector-only MRR is already 0.848, leaving less headroom, and side
views add 0.032. In July, OpenAI small scored higher than Gemini without side
views (0.625 against 0.538) and lower with them (0.656 against 0.703). Here
Gemini leads OpenAI small in every configuration. July's local model was a
different one (`nomic-embed-text`).

## Consequences

- **Default embedder:** keep `gemini-embedding-2`, including for multilingual
  deployments.
- **OpenAI-only deployments:** use `text-embedding-3-large`, not `small`.
  Small costs recall in every language, most in German.
- **Self-hosted:** of the two local models, only Qwen3-Embedding 8B is usable
  here, and mainly with side views. BGE-M3 is not recommended for this
  workload. Qwen3 needed about an hour to embed this corpus on a 24 GiB Apple
  Silicon machine, against minutes for the API models.
- **Side views:** they remain a small, mostly positive addition. The
  evidence no longer supports calling the lift large. They matter most when
  the query embedding is weak, as with Qwen3.

## Spend and runtime

- **Side-view generation (`gpt-5.6-luna`):** 200 calls in the recorded run,
  plus 76 in a first attempt that failed at Gemini's rate limit after 75
  labels.
- **Embeddings, per embedder:** 4,084 chunks and 2,000 side-view questions,
  plus one query embedding for each of the 3,000 searches.
- **Runtime:** under 4 minutes for each OpenAI model, and just over 4 for
  BGE-M3. Gemini took 22 minutes with one worker, because of its rate
  limits. Qwen3 took 67 minutes.

The server does not meter provider cost.

## Limitations

- **One query author and one corpus.** Queries come from indications text,
  which favors lexical overlap (hence BM25's 0.667). Every query has a single
  relevant label.
- **An imperfect selection.** Two targets are atorvastatin labels (a brand
  and a generic) that the first-word de-duplication did not catch. A few
  targets share an indication with other labels. This limits recall@1 for
  every model equally.
- **Translations.** They were written by the same author. Cross-lingual
  retrieval against an English corpus is not the same as retrieval over a
  multilingual corpus.
- **Defaults only.** The models ran without task types, instructions or
  dimension settings, and the local models used Ollama's default
  quantization. Microsoft's Harrier-OSS and other leading open multilingual
  models were not tested; they are not packaged for Ollama.
- **One side-view generation.** Side-view text varies between generations,
  and so would the lift.
- **Private inputs.** The frozen inputs and raw results are sealed in the
  private evidence repository, so this run cannot be replayed from the
  public checkout alone.

## December 2026 additions

**Date:** 2026-12-08. The same frozen inputs: the 200 labels, 500 queries and
2,000 side views above, nothing regenerated.

### What changed in the setup

- **More embedders:** Alibaba Cloud DashScope `text-embedding-v4` and
  `text-embedding-v3` through their OpenAI-compatible endpoint; IBM Granite
  Embedding R2 multilingual 311M and 97M; and Qwen3-Embedding 8B (Q4_K_M)
  and BGE-M3 (F16) served by a local OpenAI-compatible sidecar (llama.cpp, or
  Text Embeddings Inference for Granite) through `COGNIGRAPH_EMBEDDING_BASE_URL`.
- **Qwen3 query hints:** one more Qwen3 run with
  `COGNIGRAPH_EMBEDDING_INPUT_HINTS` on, which sends the model's query
  instruction with search queries.
- **`parent_hits`:** hybrid search can count a label's matching chunks in
  three ways. `sum` adds one reciprocal-rank term per matching chunk, as
  every September figure did. `best` keeps only the label's best chunk, and
  `collapsed` collapses chunks to labels before fusion. `best` has been the
  default since v2.9.15. Every December run reports all three; the
  September models were rerun to get them.
- **Gemini through Vertex AI:** the Gemini rerun used `gemini-embedding-2`
  on Vertex AI's `global` endpoint, through a loopback OpenAI-compatible
  bridge, because the `gemini` provider then (2.9.17) called the Gemini
  Developer API only; since 2.9.25 it runs on Vertex AI itself (see
  Consequences below).
- **Smaller OpenAI vectors:** `text-embedding-3-large` at 1536, 1024, 512 and
  256 dimensions with `COGNIGRAPH_EMBEDDING_DIMENSIONS` (default 3072). Every
  stored chunk and side-view vector was read back at the requested size.
- **Servers:** Enterprise release builds 2.9.8 (Granite), 2.9.20 (the
  OpenAI sizes) and 2.9.17 (everything else).

The reruns reproduce September under `sum`: across every configuration and
language, MRR@10 moved by at most 0.018 for Gemini through Vertex and 0.011
for the OpenAI models. Qwen3 and BGE-M3 on the llama.cpp sidecar matched their
Ollama runs within 0.007, so the serving runtime does not explain their
September scores.

### Results

MRR@10, hybrid with side views under `sum` (comparable with the first
September table):

| Embedder | EN | PT | ES | DE | FR |
|---|---:|---:|---:|---:|---:|
| Qwen3-Embedding 8B, query hints on | 0.755 | 0.734 | 0.760 | 0.768 | 0.748 |
| Qwen3-Embedding 8B, sidecar | 0.729 | 0.688 | 0.711 | 0.733 | 0.716 |
| DashScope `text-embedding-v4` | 0.707 | 0.652 | 0.620 | 0.642 | 0.631 |
| Granite R2 311M | 0.599 | 0.536 | 0.565 | 0.497 | 0.596 |
| DashScope `text-embedding-v3` | 0.547 | 0.501 | 0.499 | 0.468 | 0.536 |
| BGE-M3, sidecar | 0.543 | 0.517 | 0.480 | 0.418 | 0.471 |
| Granite R2 97M | 0.552 | 0.422 | 0.430 | 0.390 | 0.479 |

MRR@10, vector only under `best`:

| Embedder | EN | PT | ES | DE | FR |
|---|---:|---:|---:|---:|---:|
| Gemini `gemini-embedding-2` | 0.943 | 0.952 | 0.942 | 0.944 | 0.938 |
| Qwen3-Embedding 8B, query hints on | 0.917 | 0.907 | 0.903 | 0.895 | 0.906 |
| OpenAI `text-embedding-3-large` | 0.871 | 0.827 | 0.845 | 0.822 | 0.832 |
| DashScope `text-embedding-v4` | 0.817 | 0.807 | 0.729 | 0.782 | 0.785 |
| OpenAI `text-embedding-3-small` | 0.817 | 0.737 | 0.764 | 0.690 | 0.744 |
| BGE-M3 | 0.810 | 0.764 | 0.726 | 0.666 | 0.700 |
| Granite R2 311M | 0.784 | 0.645 | 0.674 | 0.624 | 0.704 |
| DashScope `text-embedding-v3` | 0.783 | 0.750 | 0.745 | 0.696 | 0.743 |
| Qwen3-Embedding 8B, hints off | 0.769 | 0.861 | 0.833 | 0.836 | 0.781 |
| Granite R2 97M | 0.681 | 0.552 | 0.550 | 0.519 | 0.585 |

MRR@10, hybrid with side views under `best` (the default search):

| Embedder | EN | PT | ES | DE | FR |
|---|---:|---:|---:|---:|---:|
| Gemini `gemini-embedding-2` | 0.905 | 0.683 | 0.777 | 0.872 | 0.758 |
| OpenAI `text-embedding-3-large` | 0.850 | 0.649 | 0.721 | 0.829 | 0.662 |
| Qwen3-Embedding 8B, query hints on | 0.827 | 0.653 | 0.736 | 0.790 | 0.684 |
| Qwen3-Embedding 8B, hints off | 0.801 | 0.612 | 0.694 | 0.746 | 0.657 |
| OpenAI `text-embedding-3-small` | 0.777 | 0.536 | 0.613 | 0.657 | 0.554 |
| DashScope `text-embedding-v4` | 0.769 | 0.530 | 0.608 | 0.684 | 0.587 |
| Granite R2 311M | 0.733 | 0.469 | 0.531 | 0.576 | 0.561 |
| Granite R2 97M | 0.705 | 0.358 | 0.439 | 0.441 | 0.443 |
| DashScope `text-embedding-v3` | 0.675 | 0.454 | 0.459 | 0.506 | 0.510 |
| BGE-M3 | 0.644 | 0.432 | 0.440 | 0.451 | 0.472 |

`text-embedding-3-large` by vector size, MRR@10 under `sum`, hybrid with
side views:

| Dimensions | EN | PT | ES | DE | FR |
|---:|---:|---:|---:|---:|---:|
| 3072 (default) | 0.795 | 0.759 | 0.749 | 0.774 | 0.770 |
| 1536 | 0.789 | 0.747 | 0.756 | 0.761 | 0.767 |
| 1024 | 0.786 | 0.718 | 0.724 | 0.758 | 0.762 |
| 512 | 0.741 | 0.699 | 0.682 | 0.720 | 0.714 |
| 256 | 0.753 | 0.661 | 0.651 | 0.630 | 0.693 |

### Findings

1. **`best` lifts vector search for every model.** Paired on the same
   English queries, vector-only MRR@10 rose by 0.09 (Gemini) to 0.28
   (BGE-M3) against `sum`, and every interval excludes zero. One label with
   many weakly matching chunks no longer outranks the label with the one
   right chunk.
2. **Under `best`, hybrid search hurts non-English queries.** With every
   model, hybrid search ranks Portuguese, Spanish and French queries far
   below vector search alone: Gemini 0.683 against 0.952 in Portuguese. With
   both legs counted once per label, BM25 weighs as much as the vectors, and
   BM25 over English labels has little to match in another language. Under
   `sum` the vector leg outvoted it. English suffers less, but for most
   models English hybrid search also stays below vector-only on this corpus
   (Gemini 0.905 against 0.943).
3. **Gemini is still best.** Under `best` it has the highest vector-only
   MRR@10 in every language. Against every model but Qwen3 with query hints,
   every paired interval excludes zero; against that one, only in Portuguese,
   Spanish and German.
4. **Query hints make Qwen3 the strongest self-hosted model.** With hints,
   Qwen3's English vector-only MRR@10 rose by 0.20 under `sum` (interval
   0.14 to 0.26), confirming the September suspicion. Under `best` it reaches
   0.895 to 0.917 in every language. In hybrid search with side views under
   `best` it is level with OpenAI `text-embedding-3-large`: no paired
   interval excludes zero.
5. **DashScope `text-embedding-v4` is level with OpenAI small, well below
   large.** It is 0.08 to 0.14 below `text-embedding-3-large` in hybrid
   search with side views under `best`. Against `text-embedding-3-small` in
   the same search it is lower in English, Portuguese and Spanish (by 0.005
   to 0.008) and higher in German and French; in vector-only search under
   `best` it is level or higher, except in Spanish. `text-embedding-v3` is weaker than v4 in
   hybrid search in every language.
6. **Granite R2 and BGE-M3 trail.** Under `best` they do reasonably in English
   vector search (0.78 to 0.81 for Granite 311M and BGE-M3), but lose much more
   than the stronger models on non-English queries. Granite 97M is weakest.
7. **`text-embedding-3-large` keeps its recall at 1536 dimensions.** Against
   the default 3072 on the same queries, 1536 is within the paired interval
   in every language. 1024 is lower only in Portuguese (by 0.04). 512 costs
   0.05 to 0.07 everywhere, and 256 up to 0.14 (German).

### Consequences

- **Cross-lingual deployments:** on 2.9.26 and later the default hybrid
  search weighs BM25 by how much of the query the documents know, and matches
  vector-only search within 0.005 for queries in another language (see
  [Evidence-weighted hybrid search and Gemini hints](#evidence-weighted-hybrid-search-and-gemini-hints)).
  On earlier versions, query the vector routes or pass `parent_hits: sum`.
- **Self-hosted:** use Qwen3-Embedding 8B with
  `COGNIGRAPH_EMBEDDING_INPUT_HINTS` on. It is the only self-hosted model
  here that comes close to the hosted ones.
- **OpenAI:** `COGNIGRAPH_EMBEDDING_DIMENSIONS=1536` halves vector memory for
  `text-embedding-3-large` without a measurable recall loss here.
- **Gemini on Vertex AI:** since 2.9.25 the `gemini` provider can run on
  Vertex AI with Google Application Default Credentials
  (`COGNIGRAPH_GEMINI_VERTEX_PROJECT`); the December run predates that and
  used a bridge.

### Runtime and limitations

- **Runtime:** DashScope v4 10 minutes and v3 9; OpenAI large 6 and small 5;
  Gemini through Vertex 8; each OpenAI size about 6. The local models are
  not comparable: Qwen3 took 88 to 99 minutes on a GPU it shared with other
  work, BGE-M3 25 minutes, and Granite 311M 49 and 97M 17 minutes on CPU
  emulation.
- **Same limits as September:** one corpus, one query author and translator,
  a single relevant label per query, one side-view generation.
- **Mixed servers:** the runs used three server patch versions; the `sum`
  reruns reproduced September within 0.018.
- **One quantization:** Qwen3 ran as Q4_K_M only.

## Evidence-weighted hybrid search and Gemini hints

**Date:** 2026-12-09. The same frozen inputs again: 200 labels, 500 queries,
2,000 side views.

### What changed in the setup

- **BM25 evidence weight:** since v2.9.26 hybrid search scales its BM25 leg
  by how much of the query the collection's vocabulary knows
  (`bm25_weight_mode: "evidence"`, the default) and leaves the leg out below
  half coverage. `"fixed"` keeps the earlier full weight. Each run reports
  both, on the same queries.
- **Gemini on Vertex AI, natively:** `gemini-embedding-2` through the
  `gemini` provider on Vertex AI with Application Default Credentials, no
  bridge, so the provider's own query and document prefixes apply.
- **Gemini query hints:** one run with `COGNIGRAPH_EMBEDDING_INPUT_HINTS`
  off and one with it on.
- **Server:** an Enterprise release build of 2.9.28.

The hints-off run reproduces both earlier Gemini runs: under `sum`, MRR@10
within 0.017 in every language for vector-only and for hybrid with side views.

### Results

Gemini `gemini-embedding-2`, MRR@10 under `parent_hits: best`:

| Search | EN | PT | ES | DE | FR |
|---|---:|---:|---:|---:|---:|
| Vector only | 0.949 | 0.947 | 0.948 | 0.948 | 0.943 |
| Hybrid, fixed BM25 weight | 0.862 | 0.547 | 0.693 | 0.797 | 0.609 |
| Hybrid, evidence weight (default) | 0.886 | 0.947 | 0.943 | 0.948 | 0.948 |
| Hybrid with side views, fixed BM25 weight | 0.905 | 0.683 | 0.775 | 0.875 | 0.780 |
| Hybrid with side views, evidence weight (default) | 0.907 | 0.928 | 0.920 | 0.940 | 0.941 |

Gemini vector-only MRR@10 under `best`, query hints off and on:

| Hints | EN | PT | ES | DE | FR |
|---|---:|---:|---:|---:|---:|
| Off | 0.949 | 0.947 | 0.948 | 0.948 | 0.943 |
| On | 0.948 | 0.938 | 0.939 | 0.947 | 0.958 |

### Findings

1. **The evidence weight removes the cross-lingual loss.** Paired against the
   fixed weight on the same queries, hybrid search rises by 0.15 (German) to
   0.40 (Portuguese), and hybrid with side views by 0.06 to 0.25; every
   interval excludes zero. In those four languages hybrid search now matches
   vector-only within 0.005: most of their queries share too few words with
   the English labels for the BM25 leg to count.
2. **English does not lose.** Hybrid rises by 0.024 (interval 0.005 to 0.049)
   and hybrid with side views by 0.002 (0.000 to 0.005). English hybrid
   search is still below vector-only on this corpus (0.886 against 0.949).
3. **Query hints make no measurable difference for Gemini.** Across 100
   paired configuration and language comparisons, hints on minus off averages
   -0.003 MRR@10 (-0.039 to +0.046); 6 intervals exclude zero, about what
   chance gives at 95%. For Qwen3-Embedding 8B the hints added up to 0.20
   (see above), so the setting matters for instruction-tuned models, not for
   Gemini.

### Limitations

- Gemini only. The evidence weight was also checked with BGE-M3 during its
  development; other models were not rerun.
- The same single-corpus, single-author limits as above. Each run took about
  11 minutes.
