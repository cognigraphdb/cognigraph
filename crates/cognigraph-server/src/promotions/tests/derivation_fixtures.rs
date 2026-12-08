//! Derivation fixtures.

use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) async fn stored_reproducible_context(
    state: &AppState,
    cas_root: &Path,
    attestor: &TestGovernancePrincipal,
    candidate: &str,
    binding: &PolicyGovernanceBinding,
    shared: Option<&ArtifactAttestationSet>,
    forge_evidence_chunk: bool,
    prepare_from_raw: bool,
    forge_prepared_output: bool,
) -> PromotionContext {
    stored_reproducible_context_variant(
        state,
        cas_root,
        attestor,
        candidate,
        binding,
        shared,
        forge_evidence_chunk,
        prepare_from_raw,
        forge_prepared_output,
        ReproducibleContextVariant::Supply,
    )
    .await
}
/// How a reproducible context's candidate and graph artifacts are encoded.
#[derive(Clone, Copy, Debug)]
pub(super) enum ArtifactEncoding {
    /// Both in canonical JSON, as an attestor must write them.
    Canonical,
    /// The candidate in compact JSON with its fields in declaration order,
    /// not sorted: the same value, not its canonical bytes.
    UnsortedCandidate,
    /// The graph pretty-printed: the same value, not its canonical bytes.
    PrettyGraph,
}
impl ArtifactEncoding {
    pub(super) fn candidate_bytes(self, candidate: &ConstructionCandidateArtifact) -> Vec<u8> {
        let canonical = cognigraph_governance::canonical_json_bytes(candidate).unwrap();
        match self {
            Self::UnsortedCandidate => {
                let unsorted = serde_json::to_vec(candidate).unwrap();
                assert_ne!(
                    unsorted, canonical,
                    "the unsorted candidate must not be canonical"
                );
                assert_eq!(
                    serde_json::from_slice::<Value>(&unsorted).unwrap(),
                    serde_json::from_slice::<Value>(&canonical).unwrap()
                );
                unsorted
            }
            Self::Canonical | Self::PrettyGraph => canonical,
        }
    }

    pub(super) fn graph_bytes(self, graph: &ReproducibleEvaluationGraphArtifact) -> Vec<u8> {
        let canonical = cognigraph_governance::canonical_json_bytes(graph).unwrap();
        match self {
            Self::PrettyGraph => {
                let pretty = serde_json::to_vec_pretty(graph).unwrap();
                assert_ne!(pretty, canonical, "the pretty graph must not be canonical");
                assert_eq!(
                    serde_json::from_slice::<Value>(&pretty).unwrap(),
                    serde_json::from_slice::<Value>(&canonical).unwrap()
                );
                pretty
            }
            Self::Canonical | Self::UnsortedCandidate => canonical,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum ReproducibleContextVariant {
    Empty,
    EmptyWithAll,
    Supply,
    SupplyAndDistribute,
    SupplyAndManufacture,
    /// A negated heading, a blank line, then the supply sentence. Version 1
    /// preparation and grounding let the heading's negation suppress the
    /// sentence; the line-aware plans keep the paragraph break and ground it.
    NegatedHeading {
        line_aware: bool,
    },
    /// The supply sentence after a contraction written with a typographic
    /// apostrophe. The attested graph is empty: only the negation-forms
    /// deriver reads the contraction as negation and reproduces it.
    TypographicNegation {
        negation_forms: bool,
    },
    /// A template supply rule over a sentence whose source name sits inside a
    /// longer word. The attested graph is empty: only the word-bounded
    /// deriver refuses the embedded surface and reproduces it.
    EmbeddedSurface {
        word_bounded: bool,
    },
    /// The supply sentence in `chunks` chunks: one derived fact per chunk.
    Repeated {
        chunks: u32,
    },
}
impl ReproducibleContextVariant {
    /// The deriver version the context pins: 1, 2 (line-aware, with the
    /// line-aware preparer), 3 (negation forms, with the same preparer) or 4
    /// (word-bounded surfaces, with the same preparer).
    pub(super) fn deriver_version(self) -> u8 {
        match self {
            Self::NegatedHeading { line_aware: true }
            | Self::TypographicNegation {
                negation_forms: false,
            } => 2,
            Self::TypographicNegation {
                negation_forms: true,
            }
            | Self::EmbeddedSurface {
                word_bounded: false,
            } => 3,
            Self::EmbeddedSurface { word_bounded: true } => 4,
            _ => 1,
        }
    }

    /// Exact raw document bytes for the raw-document (M23) corpus package.
    pub(super) fn raw_document(self) -> Vec<u8> {
        match self {
            Self::NegatedHeading { .. } => {
                b"Not for external use\r\n\r\nMeridian supplies\tCompound X.".to_vec()
            }
            Self::TypographicNegation { .. } | Self::EmbeddedSurface { .. } => {
                self.corpus_text().as_bytes().to_vec()
            }
            _ => b"\xef\xbb\xbfMeridian\r\nsupplies\tCompound X.".to_vec(),
        }
    }

    pub(super) fn relation_rules(self) -> Vec<ConstructionRelationRule> {
        let mut rules = Vec::new();
        if matches!(self, Self::SupplyAndDistribute) {
            rules.push(ConstructionRelationRule {
                source: "Meridian".into(),
                relation: "DISTRIBUTES".into(),
                target: "Compound X".into(),
                when_any: vec!["distributes Compound X".into()],
                require_in_sentence: Vec::new(),
            });
        }
        if matches!(
            self,
            Self::Supply
                | Self::SupplyAndDistribute
                | Self::SupplyAndManufacture
                | Self::NegatedHeading { .. }
                | Self::TypographicNegation { .. }
                | Self::Repeated { .. }
        ) {
            rules.push(ConstructionRelationRule {
                source: "Meridian".into(),
                relation: "SUPPLIES".into(),
                target: "Compound X".into(),
                when_any: vec!["supplies Compound X".into()],
                require_in_sentence: Vec::new(),
            });
        }
        if matches!(self, Self::EmbeddedSurface { .. }) {
            rules.push(ConstructionRelationRule {
                source: "Meridian".into(),
                relation: "SUPPLIES".into(),
                target: "Compound X".into(),
                when_any: vec!["{source} supplies {target}".into()],
                require_in_sentence: Vec::new(),
            });
        }
        if matches!(self, Self::SupplyAndManufacture) {
            rules.push(ConstructionRelationRule {
                source: "Meridian".into(),
                relation: "MANUFACTURES".into(),
                target: "Compound X".into(),
                when_any: vec!["manufactures Compound X".into()],
                require_in_sentence: Vec::new(),
            });
            rules.sort_by(|left, right| left.relation.cmp(&right.relation));
        }
        rules
    }

    pub(super) fn facts(self, evidence_chunk_id: &str) -> Vec<VerifiedGraphFact> {
        if matches!(
            self,
            Self::TypographicNegation { .. } | Self::EmbeddedSurface { .. }
        ) {
            return Vec::new();
        }
        let chunk_ids = match self {
            Self::Repeated { .. } => self.chunk_ids(),
            _ => vec![evidence_chunk_id.to_string()],
        };
        chunk_ids
            .iter()
            .flat_map(|chunk_id| {
                self.relation_rules()
                    .into_iter()
                    .map(|rule| VerifiedGraphFact {
                        source: rule.source,
                        relation: rule.relation,
                        target: rule.target,
                        evidence_chunk_id: chunk_id.clone(),
                    })
            })
            .collect()
    }

    /// Identifiers of the prepared corpus chunks, in corpus order.
    pub(super) fn chunk_ids(self) -> Vec<String> {
        match self {
            Self::Repeated { chunks } => (0..chunks)
                .map(|chunk| format!("m22-corpus-chunk-{chunk:06}"))
                .collect(),
            _ => vec!["m22-corpus-chunk".into()],
        }
    }

    /// The prepared corpus chunks, one per chunk id, each with the corpus text.
    pub(super) fn prepared_chunks(self) -> Vec<PreparedChunkArtifact> {
        self.chunk_ids()
            .into_iter()
            .map(|id| PreparedChunkArtifact {
                id,
                title: "Meridian supply".into(),
                text: self.corpus_text().into(),
            })
            .collect()
    }

    pub(super) fn corpus_text(self) -> &'static str {
        match self {
            Self::Empty => "Meridian supplies Compound X and distributes Compound X.",
            Self::EmptyWithAll => {
                "Meridian supplies Compound X, distributes Compound X, and manufactures Compound X."
            }
            Self::Supply | Self::Repeated { .. } => "Meridian supplies Compound X.",
            Self::NegatedHeading { .. } => "Not for external use\n\nMeridian supplies Compound X.",
            Self::TypographicNegation { .. } => {
                "It isn\u{2019}t true that Meridian supplies Compound X."
            }
            Self::EmbeddedSurface { .. } => "Submeridian supplies Compound X.",
            Self::SupplyAndDistribute => {
                "Meridian supplies Compound X, distributes Compound X, and manufactures Compound X."
            }
            Self::SupplyAndManufacture => {
                "Meridian supplies Compound X, distributes Compound X, and manufactures Compound X."
            }
        }
    }
}
