import {
  HighlightStyle,
  LanguageSupport,
  StreamLanguage,
  type StreamParser,
  type StringStream,
  syntaxHighlighting,
} from "@codemirror/language";
import { tags } from "@lezer/highlight";

interface CgqlStreamState {
  inString: boolean;
  escaped: boolean;
  afterDot: boolean;
}

const keywords = new Set([
  "AGGREGATE",
  "ANALYZE",
  "AND",
  "ANY",
  "ASC",
  "COLLATE",
  "COLLECT",
  "COUNT",
  "DESC",
  "DISTINCT",
  "EXPLAIN",
  "FILTER",
  "FOR",
  "IN",
  "INBOUND",
  "INSERT",
  "INTO",
  "LET",
  "LIMIT",
  "NOT",
  "OPTIONS",
  "OR",
  "OUTBOUND",
  "REMOVE",
  "REPLACE",
  "RETURN",
  "SORT",
  "TEXT_SEARCH",
  "TO",
  "UPDATE",
  "UPSERT",
  "VECTOR_SEARCH",
  "WITH",
]);

// What only AGGREGATE takes. The others are functions, and COUNT a keyword.
const aggregates = new Set(["COUNT_DISTINCT"]);

// The functions the engine registers; a test compares the two lists.
const functions = new Set([
  "ABS",
  "ATTRIBUTES",
  "AVG",
  "BYTE_LENGTH",
  "BYTE_SPAN",
  "CEIL",
  "COALESCE",
  "CONCAT",
  "CONCAT_SEPARATOR",
  "CONTAINS",
  "COSINE_SIMILARITY",
  "DATE_ADD",
  "DATE_DAY",
  "DATE_DAYOFWEEK",
  "DATE_DIFF",
  "DATE_HOUR",
  "DATE_MINUTE",
  "DATE_MONTH",
  "DATE_SECOND",
  "DATE_TIMESTAMP",
  "DATE_TRUNC",
  "DATE_YEAR",
  "DOCUMENT",
  "EXP",
  "FIRST",
  "FLATTEN",
  "FLOOR",
  "HAS",
  "INTERSECTION",
  "IS_SAME_COLLECTION",
  "KEEP",
  "LAST",
  "LENGTH",
  "LOG",
  "LOG10",
  "LOWER",
  "MAX",
  "MEDIAN",
  "MERGE",
  "MIN",
  "MINUS",
  "NORMALIZE_NFC",
  "NOT_NULL",
  "NOW",
  "PARSE_IDENTIFIER",
  "PERCENTILE",
  "POSITION",
  "POW",
  "RANGE",
  "REGEX_REPLACE",
  "REGEX_TEST",
  "REVERSE",
  "ROUND",
  "SLICE",
  "SORTED",
  "SORTED_UNIQUE",
  "SPLIT",
  "SQRT",
  "STARTS_WITH",
  "STDDEV",
  "STDDEV_SAMPLE",
  "SUBSTRING",
  "SUM",
  "TO_BOOL",
  "TO_NUMBER",
  "TO_STRING",
  "TRIM",
  "TYPENAME",
  "UNIQUE",
  "UNSET",
  "UPPER",
  "VALUES",
  "VARIANCE",
  "VARIANCE_SAMPLE",
  "ZIP",
]);

const parser: StreamParser<CgqlStreamState> = {
  name: "cgql",
  startState: () => ({ inString: false, escaped: false, afterDot: false }),
  token(stream, state) {
    if (state.inString) return readString(stream, state);
    if (stream.eatSpace()) return null;
    const isField = state.afterDot;
    state.afterDot = false;
    if (stream.match("//")) {
      stream.skipToEnd();
      return "comment";
    }
    if (stream.peek() === '"') {
      stream.next();
      state.inString = true;
      return readString(stream, state);
    }
    // A backtick inside the name is written twice.
    if (stream.match(/^`(?:[^`]|``)*`?/)) return isField ? "propertyName" : "variableName";
    if (stream.match(/^@[A-Za-z_][A-Za-z0-9_]*/)) return "variableName.special";
    if (stream.match(/^-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/)) return "number";
    if (stream.match(/^(?:==|!=|<=|>=|\.\.|[+*/%<>=-])/)) return "operator";
    if (stream.match(".")) {
      state.afterDot = true;
      return "punctuation";
    }
    if (stream.match(/^[{}[\](),:]/)) return "punctuation";
    if (stream.match(/^[A-Za-z_][A-Za-z0-9_]*(?=\s*:)/)) return "propertyName";
    if (stream.match(/^[A-Za-z_][A-Za-z0-9_]*/)) {
      if (isField) return "propertyName";
      const value = stream.current().toUpperCase();
      if (value === "TRUE" || value === "FALSE") return "bool";
      if (value === "NULL") return "null";
      if (keywords.has(value)) return "keyword";
      if (functions.has(value) || aggregates.has(value)) return "variableName.function";
      return "variableName";
    }
    stream.next();
    return null;
  },
  languageData: {
    closeBrackets: { brackets: ["(", "[", "{", '"', "`"] },
    commentTokens: { line: "//" },
  },
};

function readString(stream: StringStream, state: CgqlStreamState) {
  while (!stream.eol()) {
    const character = stream.next();
    if (state.escaped) {
      state.escaped = false;
    } else if (character === "\\") {
      state.escaped = true;
    } else if (character === '"') {
      state.inString = false;
      break;
    }
  }
  return "string";
}

const highlightStyle = HighlightStyle.define([
  { tag: tags.keyword, color: "#0b6478", fontWeight: "600" },
  { tag: tags.function(tags.variableName), color: "#7654a8" },
  { tag: tags.variableName, color: "#183f54" },
  { tag: tags.special(tags.variableName), color: "#a15c00" },
  { tag: tags.propertyName, color: "#426b7c" },
  { tag: tags.string, color: "#b13c52" },
  { tag: tags.number, color: "#188249" },
  { tag: [tags.bool, tags.null], color: "#7654a8" },
  { tag: tags.comment, color: "#7a8784", fontStyle: "italic" },
  { tag: tags.operator, color: "#53605e" },
  { tag: tags.punctuation, color: "#687572" },
]);

export const cgqlLanguage = new LanguageSupport(StreamLanguage.define(parser), [
  syntaxHighlighting(highlightStyle),
]);
