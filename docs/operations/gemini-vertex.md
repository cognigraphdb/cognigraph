# Gemini on Vertex AI

A deployment on Google Cloud can reach Gemini through Vertex AI with
Application Default Credentials (ADC) instead of a Gemini API key. Vertex
mode serves the `gemini` embedding provider and the Gemini completion,
side-view lanes alike; the OpenAI judges are not affected.

## Settings

| Setting | Value |
|---|---|
| `COGNIGRAPH_GEMINI_VERTEX_PROJECT` | The Google Cloud project that runs Vertex AI. Setting it turns Vertex mode on |
| `COGNIGRAPH_GEMINI_VERTEX_LOCATION` | `global` when unset, where `gemini-embedding-2` is served. A region such as `us-central1` sends requests to `https://us-central1-aiplatform.googleapis.com`; check that the model is served there |
| `COGNIGRAPH_EMBEDDING_PROVIDER` | `gemini`, for embeddings on Vertex AI |
| `GEMINI_API_KEY`, `GEMINI_BASE_URL` | Unset. Either one together with the project stops the start: a key is not how Vertex AI authenticates, and Vertex requests go to the location's own endpoint |

With the project set and no OpenAI key, the completion lane selects Gemini
on Vertex AI as it would select Gemini with a key; name
`COGNIGRAPH_COMPLETION_PROVIDER` or `COGNIGRAPH_SIDEVIEWS_PROVIDER` to choose
otherwise. `COGNIGRAPH_EMBEDDING_MODEL`, `COGNIGRAPH_EMBEDDING_DIMENSIONS`,
`COGNIGRAPH_EMBEDDING_INPUT_HINTS` and `COGNIGRAPH_COMPLETION_MODEL` mean
what they mean with a key.

## Credentials

The server looks for credentials in the order Google's own libraries use:

1. The file named by `GOOGLE_APPLICATION_CREDENTIALS`. A name that cannot be
   read stops the start; the search does not go on to the next source.
2. The gcloud ADC file, written by `gcloud auth application-default login`:
   `application_default_credentials.json` in `$CLOUDSDK_CONFIG`, or else in
   `~/.config/gcloud` (`%APPDATA%\gcloud` on Windows).
3. The metadata server of a Compute Engine VM, a GKE pod with Workload
   Identity, or Cloud Run (`GCE_METADATA_HOST` moves it, as with Google's
   libraries).

A credentials file is either:

- `authorized_user`, a user's refresh token (what gcloud writes). Requests
  name the file's `quota_project_id`, or else the Vertex project, as the
  project to bill (`x-goog-user-project`), which user credentials need.
- `service_account`, a service account key. The server signs an RS256
  assertion with the key and exchanges it for a token.

Any other `type`, such as `external_account` (workload identity federation)
or `impersonated_service_account`, stops the start with the type named. A
file's `token_uri` must be HTTPS (plain HTTP is accepted only to the machine
itself, for a local test endpoint), and a redirect from it is not followed,
since the request carries the file's secrets. The token is asked for the
`cloud-platform` scope, from the metadata server too, whatever access scopes
the machine was given; the account needs the Vertex AI User role
(`roles/aiplatform.user`) on the project. The metadata server is always
reached directly, never through `HTTP_PROXY`.

## Start and tokens

At start the server reads the credentials and obtains one access token, so
credentials that cannot work stop the start, naming
`COGNIGRAPH_GEMINI_VERTEX_PROJECT`, with exit status 78 like every other
invalid configuration, rather than failing the first request. On success it
logs `Gemini on Vertex AI: Application Default Credentials gave an access
token` with the project, the location and the kind of credentials, and
`Embedding provider: Gemini on Vertex AI` when embeddings use it.

The token is kept and replaced five minutes before it expires (halfway
through its life when it was issued for less than ten minutes). Requests
that find it due at the same time wait for one shared refresh. If no new
token can be had, the current one serves until it actually expires, and the
token endpoint is not asked again for ten seconds; in that time, requests
that find no working token fail at once with the last error rather than each
asking again. A request answered 401 replaces the token once and is sent
again; a second 401 is returned as the provider's error. Access tokens,
refresh tokens, client secrets and keys are not written to logs, errors or
the health output.

## Requests

Embeddings call
`/v1/projects/{project}/locations/{location}/publishers/google/models/{model}:embedContent`
with one text per request, at most eight at a time for one batch, and keep
the answers in input order. Completions call `:generateContent` on the same
path. Both are retried like every provider call (see `COGNIGRAPH_EMBEDDING_PROVIDER`
in the [configuration reference](configuration.md)).
