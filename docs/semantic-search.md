# Semantic search

Keyword search finds the notes that contain the words you type. Semantic
search finds the notes that *mean* something close to what you type, even
when they use other words or another language: `comment poser des vacances`
finds a note titled "Requesting holidays".

- The search box of the web app combines both (**hybrid** search).
- AI clients get it through the MCP `search` tool, which combines both in the same way
  and tells them so (`"mode": "hybrid"`, see [mcp.md](mcp.md#how-search-answers)).
- Everything is computed on your server. No text, query or vector is sent to
  any third-party service.

Semantic search is **off by default**. It needs an embedding model, which is
a separate download of about 480 MB.

## Enabling it

**From the app**: an administrator clicks *Enable semantic search* in the
administration pages. The server downloads the model in the background (the
page shows the progress), verifies it, then indexes every brain. Search
keeps working by keywords in the meantime.

**From the server**:

```sh
sudo memex model install      # download, verify, install, turn semantic search on
memex model status
sudo memex model remove       # delete the model, turn it off (--purge also drops the vectors)
```

A running server notices the installed model within a minute; no restart is
needed. An installation script that wants semantic search from the start
runs `memex model install` once the instance is installed.

### Without Internet access

The only network access semantic search ever makes is that one download,
from the GitHub release of the version you run
(`memex-model-<model-id>.tar.gz` and its `.sha256`). On a machine that
cannot reach it, download the archive elsewhere and install it from a file:

```sh
sudo memex model install --from /path/to/memex-model-potion-multilingual-128M.tar.gz
```

`--from` also accepts an unpacked model directory. `MEMEX_MODEL_URL` replaces
the base URL of the download (an internal mirror holding the two files).

## The model

| | |
| --- | --- |
| Model | [`minishlab/potion-multilingual-128M`](https://huggingface.co/minishlab/potion-multilingual-128M), revision `73908c3438cf03b6a01bcb9611d62b23d0726f08` |
| Kind | Static embeddings ([Model2Vec](https://github.com/MinishLab/model2vec)), 101 languages, distilled from `BAAI/bge-m3` |
| Vectors | 256 dimensions |
| Size | 531 MB on disk (512 MB of weights, 19 MB of tokenizer); 483 MB to download |
| License | MIT |
| Attribution | potion-multilingual-128M by the Minish Lab (Stephan Tulkens and Thomas van Dongen). Copyright (c) 2024 Thomas van Dongen. |

The model's files are redistributed unchanged, with its license text and
its model card, in the release archive. The MIT license allows this; the
notice is in `crates/memex-embed/models/potion-multilingual-128M.LICENSE`
and is installed next to the weights.

A static model has no neural network to run: each token of the vocabulary
has a vector, and the vector of a text is the normalized average of the
vectors of its tokens. That is what makes it run in plain Rust inside the
single static binary, on any CPU, at thousands of passages per second per
core. The tokenizer (SentencePiece-style Unigram) is implemented in
`memex-embed` and checked against the reference `tokenizers` library in the
tests.

### Integrity

The model is data, not code, but it is still checked:

- The binary has the SHA-256 of every file of the model compiled in
  (`crates/memex-embed/models/potion-multilingual-128M.json`). A download is
  installed only if its files match them, so neither the release page nor
  the network is trusted. The `.sha256` next to the archive only detects a
  damaged download early.
- An installed model directory has a `manifest.json` listing its files with
  their SHA-256. Every file is checked against it each time the model is
  loaded; a model that does not match is not used and search stays on
  keywords.
- `--from` installs whatever valid model directory you give it: that is an
  explicit choice of the administrator. Its files are checked against its
  own manifest.

## How it works

1. **Chunks.** Each Markdown or text note is cut into passages of about 250
   tokens: never across a heading, at sentence boundaries, code blocks kept
   whole when they are small enough, with a short overlap between
   consecutive passages of a section. YAML front matter is not embedded,
   nor are the archived passages of a note ([soft forgetting](api.md#soft-forgetting));
   the note's title, the headings above the passage and the note's tags are
   put in front of each passage before it goes to the model.
2. **Vectors.** One row per passage in the `embeddings` table of the
   database: path, position, byte range in the note, content hash of the
   note, model id, and the normalized vector (256 little-endian `f32`).
3. **Indexing** happens in the background and never delays a write. A
   worker embeds a note a few seconds after its last change. What remains to
   be done is not kept in a queue: it is the difference between the file
   index and the `embeddings` table, so a restart resumes exactly where
   things were. A moved or copied note takes the vectors of the identical
   content instead of being embedded again; a deleted note loses them; a
   different model id embeds everything again.
4. **Search.** The query is embedded and compared (cosine similarity) with
   every passage of the brain the caller may read, in parallel over the CPU
   cores. A note scores as its best passage.
5. **Hybrid.** The keyword results and the semantic results are merged by
   reciprocal rank fusion (each note scores `1 / (60 + rank)` on each side,
   summed). Each hit says which side found it (`keyword`, `semantic` or
   `both`). A keyword hit shows its usual excerpt with the matches
   highlighted; a semantic-only hit shows its best passage.

## Rights and privacy

- Semantic search goes through the same service layer as everything else,
  with the caller's identity: a user, a guest or an AI client capped to some
  folders only gets notes they can read.
- Passages of notes the caller cannot read are skipped **before** scoring.
  They are not ranked and then removed: they take no part in the
  computation, so they cannot change the order or the scores of visible
  results.
- Vectors live in the instance's database, next to the notes they come
  from, and are covered by the same backups. Like the search index, they are
  derived data: anyone who can read the database can read the notes anyway.
- Nothing leaves the server: no telemetry, no remote inference, no model
  hub. The download of the model reveals to GitHub that an instance of this
  version installed it, nothing more.

## Resource use and limits

Measured on a 4-core x86_64 virtual machine with the static musl binary:

| | |
| --- | --- |
| Indexing | A 1,000-note brain (6,000 passages) is chunked, embedded and stored in 1.4 seconds. Embedding alone runs at 4,000 to 5,500 passages of 180 tokens per second and per core. |
| Loading the model | 1 to 1.5 seconds (hashing 531 MB, building the vocabulary) |
| Memory | The server grows from 22 MB to about 100 MB of resident memory when the model is loaded (126 MB at the peak of loading) and stood at 119 MB after indexing 1,040 notes. About 85 MB of that is private (the vocabulary); the rest is the part of the weights file that the vocabulary in use touches. |
| Query | 10 to 16 µs to embed the query, then about 1.5 ms per 20,000 passages to compare (16 to 25 ms for 200,000); 3 to 4 ms for a hybrid search over HTTP on the 6,000-passage brain |
| Disk | about 1.2 kB per passage in the database, plus the model |

The weights are memory-mapped, not read into memory: only the rows of
tokens that actually occur are paged in, and those pages belong to the
kernel's page cache, which reclaims them under memory pressure. A server
with very varied content can map a larger part of the 512 MB file; it never
needs it all in RAM.

- **Brain size.** Search is a linear scan, which is exact and needs no
  index to maintain. It is comfortable up to roughly **200,000 passages per
  brain** (some 50,000 typical notes): about 20 ms per query and 205 MB of
  vectors in memory. Beyond that it still works but gets proportionally
  slower; an approximate index would be the next step.
- **Vector cache.** The vectors of a brain are loaded into memory at its
  first query and dropped when its notes change. The cache holds at most
  512 MB over all brains; the least recently used brain is evicted first,
  and a brain larger than the whole budget is read from the database at
  each query instead of being cached.
- **Files.** Only `.md`, `.markdown` and `.txt` files are embedded, and only
  their first megabyte. Files that are not valid UTF-8 are skipped.
- **Stale excerpts.** For a few seconds after an edit, a note is still found
  through its previous content.
- **Quality.** A static model does not read word order: it is good at
  topics and paraphrases, weaker at negation and at questions whose answer
  shares no vocabulary field with the note. That is one reason why the
  default mode is hybrid.
- **Moved notes** keep the vectors computed at their previous path,
  including the title that was put in front of each passage. A note without
  a heading, whose title is its file name, keeps its old name as context
  until it is next edited.

## Choosing the model: the evaluation

The model had to run inside a static musl binary for x86_64 and aarch64, on
CPU, with no native runtime to ship. Two candidates were measured on the
same machine (4 cores) and the same test set
(`crates/memex-embed/tests/data/retrieval.json`: 40 notes, 20 in English and
20 in French, and 80 queries that paraphrase them, half of them in the other
language than the note they look for).

| | `potion-multilingual-128M` (static) | `intfloat/multilingual-e5-small` (transformer) |
| --- | --- | --- |
| Runs with | tokenizer + table lookup | `candle` 0.11, 12 layers |
| recall@5, all 80 queries | **0.938** | 0.975 |
| recall@5, same language (EN→EN / FR→FR) | 0.950 (0.95 / 0.95) | 1.000 (1.00 / 1.00) |
| recall@5, cross-lingual (FR→EN / EN→FR) | 0.925 (0.90 / 0.95) | 0.950 (0.95 / 0.95) |
| recall@1 / MRR | 0.69 / 0.80 | 0.75 / 0.83 |
| Indexing, passages of about 180 tokens per second (4 cores) | **5,000 to 12,000** | 5.3 |
| A 1,000-note brain (3,000 such passages) | under 1 s | about 9 minutes |
| Embedding a query | 10 to 16 µs | 35 ms |
| Model on disk | 531 MB | 488 MB |
| Memory with the model loaded | about 100 MB resident | 750 MB resident, 1.2 GB peak |
| License | MIT | MIT |

The transformer finds three more notes out of eighty and is a thousand
times slower: indexing a modest brain would take minutes of full CPU on a
small server, where the static model takes a second. The static model is
adequate on the test set, including across languages, so it was chosen.

The static model was first measured with the reference `tokenizers` library
(6,500 passages per second, and 450 MB of memory for the vocabulary alone);
the tokenizer written for Memex produces identical token ids on the 20,000
texts of the comparison test and is what the numbers above reflect. Only
the static model is built into the binary and was built for
`x86_64-unknown-linux-musl`; the transformer was only run on the
development host.

### Reproducing

The numbers of the chosen model are printed by a test that needs the model
files and is skipped without them:

```sh
packaging/package-model.sh /tmp/model          # downloads from Hugging Face, checks the pinned hashes
tar -xzf /tmp/model/memex-model-potion-multilingual-128M.tar.gz -C /tmp/model
MEMEX_TEST_MODEL_DIR=/tmp/model/memex-model-potion-multilingual-128M \
    cargo test -p memex-embed --release --test real_model -- --nocapture
```

It fails if recall@5 drops under 0.90 overall or under 0.85 for any of the
four language directions, and if the tokenizer disagrees with the reference
library on any of 20,000 texts. Without `MEMEX_TEST_MODEL_DIR` these tests
return at once (cargo reports them as passed, with a "skipped" line on
standard error), so they are not part of the default CI run, which would
need a 480 MB download; run them when touching the tokenizer, the pooling
code or the model manifest. Every other test uses a deterministic stand-in
for the model, or a tiny generated one, and needs no file.

The transformer column came from a throwaway harness (the same test set,
`candle-transformers`' BERT, mean pooling, the `query: ` / `passage: `
prefixes the model expects) that is not kept in the repository.

## Using another model

A Model2Vec model with a SentencePiece-style tokenizer (a Unigram model
behind a Metaspace pre-tokenizer, as the multilingual ones have) can be
installed with `--from`: a directory holding `model.safetensors` (an
`embeddings` tensor of 32-bit floats), `tokenizer.json` and a
`manifest.json` like this one:

```json
{
  "format": 1,
  "id": "my-model-v1",
  "name": "My model",
  "kind": "model2vec",
  "dimensions": 256,
  "max_tokens": 512,
  "min_score": 0.1,
  "license": "MIT",
  "attribution": "Who made it.",
  "files": [
    { "name": "model.safetensors", "sha256": "…", "size": 123 },
    { "name": "tokenizer.json", "sha256": "…", "size": 456 }
  ]
}
```

`min_score` is the cosine similarity under which a passage is treated as
unrelated to the query; it depends on the model. A tokenizer of another
kind (WordPiece, BPE) is refused when the model is loaded, and search stays
on keywords. Installing a model with another `id` makes the server embed
every note again.
