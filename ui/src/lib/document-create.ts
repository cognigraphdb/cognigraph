import type { DocumentDraft } from "../types.ts";

/// The `POST /api/documents` body for the create dialog: the target collection
/// and the three fields the dialog collects, nothing else. The server stamps
/// `_key`, `_id`, `created_at` and `updated_at`; the console must not add an
/// owner, status, tags or timestamps the user never entered.
export function documentCreateBody(collection: string, draft: DocumentDraft) {
  return {
    collection,
    title: draft.title,
    category: draft.category,
    summary: draft.summary,
  };
}
