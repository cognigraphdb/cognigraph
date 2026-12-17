import {
  CheckCircle,
  CircleNotch,
  Copy,
  FloppyDisk,
  Lightning,
  PencilSimple,
  Trash,
  X,
} from "@phosphor-icons/react";
import { Button, Input, Tabs, Tooltip } from "antd";
import { type RefObject, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useCopy } from "../hooks/useCopy.ts";
import { embeddingSourceText } from "../lib/api-documents.ts";
import { copyFailure, selectText } from "../lib/clipboard.ts";
import { type DocumentEdit, editedDocument } from "../lib/document-edit.ts";
import { documentDisplayJson, documentJson } from "../lib/documents.ts";
import { returnFocus } from "../lib/focus.ts";
import type { GraphDocument, InspectorTab } from "../types.ts";
import { useAccess } from "./AccessBoundary.tsx";
import { ErrorAlert } from "./ErrorAlert.tsx";
import { JsonCode } from "./JsonCode.tsx";

interface DocumentInspectorProps {
  document: GraphDocument;
  onEditing: (id: string | undefined) => void;
  onClose: () => void;
  onDelete: () => void;
  onUpdate: (edit: DocumentEdit) => Promise<void>;
  /// Embeds the document server-side; resolves when the refreshed
  /// document has replaced this one.
  onEmbed: () => Promise<void>;
  /** Takes the focus when the inspector is removed while it has it. */
  fallbackFocus?: RefObject<HTMLElement | null>;
}

export function DocumentInspector({
  document,
  onEditing,
  onClose,
  onDelete,
  onUpdate,
  onEmbed,
  fallbackFocus,
}: DocumentInspectorProps) {
  const { dataWrite } = useAccess();
  const [tab, setTab] = useState<InspectorTab>("json");
  const panel = useRef<HTMLElement>(null);
  useLayoutEffect(() => {
    const own = panel.current;
    return () => {
      if (own?.contains(window.document.activeElement)) returnFocus(null, fallbackFocus);
    };
  }, [fallbackFocus]);
  const [editing, setEditing] = useState(false);
  useLayoutEffect(() => {
    if (!editing) return;
    onEditing(document._id);
    return () => onEditing(undefined);
  }, [editing, document._id, onEditing]);
  const [editBase, setEditBase] = useState(document);
  const [draft, setDraft] = useState(() => documentJson(document));
  const displayJson = useMemo(() => documentDisplayJson(document), [document]);
  const [error, setError] = useState("");
  const { state: copyState, copy, clear: clearCopy } = useCopy(1400);
  const keyText = useRef<HTMLElement>(null);
  const copied = copyState === "copied";
  // A copy failure is about the key it was for.
  // biome-ignore lint/correctness/useExhaustiveDependencies: reset when the key changes
  useEffect(() => clearCopy(), [document._key, clearCopy]);
  const [embedding, setEmbedding] = useState(false);
  const [saving, setSaving] = useState(false);
  const embeddable = embeddingSourceText(document).length > 0;

  const embed = async () => {
    if (!dataWrite) return;
    setEmbedding(true);
    try {
      await onEmbed();
    } finally {
      setEmbedding(false);
    }
  };

  useEffect(() => {
    if (!editing) {
      setDraft(documentJson(document));
      setError("");
    }
  }, [document, editing]);

  const copyKey = () => copy(document._key, () => selectText(keyText.current));

  const save = async () => {
    if (!dataWrite) return;
    let updated: DocumentEdit;
    try {
      updated = editedDocument(editBase, draft);
    } catch (cause) {
      setError(cause instanceof SyntaxError ? "The document is not valid JSON." : String(cause));
      return;
    }
    setSaving(true);
    try {
      await onUpdate(updated);
      setEditing(false);
      setError("");
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Document update failed.");
    } finally {
      setSaving(false);
    }
  };

  const jsonContent = !editing ? (
    <JsonCode value={displayJson} />
  ) : (
    <div className="editor-wrap">
      <p className="editor-guidance">
        Save updates changed fields. To clear a value, use null; field removal is unsupported. _id,
        _key, _rev, created_at and updated_at are read-only.
      </p>
      <Input.TextArea
        aria-label="Document JSON"
        onChange={(event) => setDraft(event.target.value)}
        // What is typed after Save would not be sent, and success closes the
        // editor.
        readOnly={saving}
        spellCheck={false}
        value={draft}
      />
      {error ? <ErrorAlert title={error} /> : null}
    </div>
  );

  return (
    <aside className="inspector" ref={panel}>
      <header className="inspector-header">
        <div className="key-block">
          <span>KEY</span>
          <div>
            <strong ref={keyText}>{document._key}</strong>
            <Tooltip title={copied ? "Copied" : "Copy document key"}>
              <Button
                aria-label="Copy document key"
                icon={
                  copied ? (
                    <CheckCircle aria-hidden="true" size={17} />
                  ) : (
                    <Copy aria-hidden="true" size={17} />
                  )
                }
                onClick={() => void copyKey()}
                size="small"
                type="text"
              />
            </Tooltip>
          </div>
          {copyState === "unavailable" || copyState === "failed" ? (
            <p className="copy-failure" role="alert">
              {copyFailure(copyState, "key")}
            </p>
          ) : null}
        </div>
        <div className="inspector-actions">
          {editing ? (
            <>
              <Button
                disabled={!dataWrite || saving}
                icon={<FloppyDisk aria-hidden="true" size={17} />}
                onClick={() => void save()}
              >
                {saving ? "Saving…" : "Save"}
              </Button>
              <Button disabled={!dataWrite || saving} onClick={() => setEditing(false)}>
                Cancel
              </Button>
            </>
          ) : (
            <Button
              disabled={!dataWrite}
              title={!dataWrite ? "Your role has read-only access." : undefined}
              icon={<PencilSimple aria-hidden="true" size={17} />}
              onClick={() => {
                setEditBase(document);
                setDraft(documentJson(document));
                setEditing(true);
              }}
            >
              Edit
            </Button>
          )}
          <Button
            danger
            disabled={!dataWrite || saving}
            icon={<Trash aria-hidden="true" size={17} />}
            onClick={onDelete}
          >
            Delete
          </Button>
          <Button
            aria-label="Close inspector"
            disabled={saving}
            icon={<X aria-hidden="true" size={20} />}
            onClick={onClose}
            type="text"
          />
        </div>
      </header>

      <Tabs
        activeKey={tab}
        className="inspector-tabs"
        items={[
          {
            key: "json",
            label: "JSON",
            children: <div className="inspector-content">{jsonContent}</div>,
          },
          {
            key: "metadata",
            label: "Metadata",
            children: (
              <div className="inspector-content">
                <Metadata document={document} />
              </div>
            ),
          },
        ]}
        onChange={(key) => setTab(key as InspectorTab)}
      />

      <footer className="inspector-footer">
        <span className={`embedding-status ${document.embedding}`}>
          <CheckCircle aria-hidden="true" size={15} /> Embedding: {document.embedding}
        </span>
        {document.model && <span>Model: {document.model}</span>}
        {document.dimensions && <span>Dimensions: {document.dimensions}</span>}
        <Tooltip
          title={
            embeddable
              ? "Embeds the document's title (or name, or its key without either), summary or description and its other text fields; the text is kept in embedding_text"
              : "This document has no embeddable text"
          }
        >
          <Button
            className="embed-button"
            disabled={!dataWrite || embedding || editing || !embeddable}
            icon={
              embedding ? (
                <CircleNotch className="cg-spin" weight="bold" />
              ) : (
                <Lightning aria-hidden="true" size={15} />
              )
            }
            onClick={() => void embed()}
            size="small"
          >
            {embedding
              ? "Embedding…"
              : document.embedding === "ready"
                ? "Re-embed"
                : "Generate embedding"}
          </Button>
        </Tooltip>
      </footer>
    </aside>
  );
}

function Metadata({ document }: { document: GraphDocument }) {
  return (
    <dl className="metadata-list">
      <div>
        <dt>Collection</dt>
        <dd>{document._id.split("/")[0]}</dd>
      </div>
      <div>
        <dt>Identifier</dt>
        <dd>{document._id}</dd>
      </div>
      <div>
        <dt>Created</dt>
        <dd>{document.createdAt}</dd>
      </div>
      <div>
        <dt>Updated</dt>
        <dd>{document.updatedAt}</dd>
      </div>
      <div>
        <dt>Owner</dt>
        <dd>{document.owner}</dd>
      </div>
      <div>
        <dt>Tags</dt>
        <dd>{document.tags.join(", ")}</dd>
      </div>
    </dl>
  );
}
