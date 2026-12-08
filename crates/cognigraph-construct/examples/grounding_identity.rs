//! Grounding output over every fixture corpus and a synthetic non-ASCII
//! corpus (template triggers, sentence gates, vetoes, negation, blank-line
//! clauses), one JSON line per chunk: grounded facts with trigger, span and
//! attribution under both grounding revisions, mentions, and whether each
//! rule trigger is affirmed. Two builds that ground alike print the same
//! lines.
//!
//! `cargo run -p cognigraph-construct --example grounding_identity`

use std::path::Path;

use cognigraph_construct::*;
use serde_json::json;

fn chunks(path: &Path) -> Vec<Chunk> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> T {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn synthetic() -> (SpaceType, Vec<VetoRule>, Vec<Chunk>) {
    let entity = |name: &str, aliases: &[&str]| EntityDef {
        name: name.into(),
        entity_type: "thing".into(),
        aliases: aliases.iter().map(|a| a.to_string()).collect(),
    };
    let rule =
        |source: &str, relation: &str, target: &str, when: &[&str], gate: Vec<EndpointRef>| {
            RelationRule {
                source: source.into(),
                relation: relation.into(),
                target: target.into(),
                when_any: when.iter().map(|w| w.to_string()).collect(),
                require_in_sentence: gate,
                trigger_provenance: Default::default(),
            }
        };
    let space = SpaceType {
        id: "synthetic".into(),
        name: "synthetic".into(),
        version: 1,
        description: String::new(),
        entities: vec![
            entity("Straße AG", &["STRASSE", "Straßen-Gruppe"]),
            entity("İstanbul Lab", &["istanbul lab", "IST"]),
            entity("Ωmega", &["ΩΜΕΓΑ"]),
            entity("東京 Corp", &["東京"]),
            entity("Beta", &["β"]),
        ],
        relation_rules: vec![
            rule(
                "Straße AG",
                "OWNS",
                "Beta",
                &["owns", "{source} kontrolliert {target}"],
                vec![],
            ),
            rule(
                "İstanbul Lab",
                "TESTS",
                "Ωmega",
                &["tests", "prüft"],
                vec![EndpointRef::Source, EndpointRef::Target],
            ),
            rule(
                "東京 Corp",
                "SUPPLIES",
                "Beta",
                &["供給", "{target} from {source}"],
                vec![EndpointRef::Target],
            ),
            rule("Ωmega", "BLOCKS", "Beta", &["blocks"], vec![]),
        ],
    };
    let vetoes = vec![VetoRule {
        source: "Ωmega".into(),
        relation: "BLOCKS".into(),
        target: "Beta".into(),
        when_any: vec!["ÜBUNG".into(), "  ".into()],
    }];
    let texts = [
        "STRASSE owns β. Die Straße AG kontrolliert Beta seit 2020.",
        "Straße AG does not own Beta; Straßen-Gruppe owns β anyway.",
        "İstanbul Lab tests Ωmega daily. IST prüft ΩΜΕΓΑ nicht.",
        "Tests were run. Later, istanbul lab tests nothing about ωmega",
        "東京 Corp 供給 Beta. β from 東京 is cheaper.",
        "Ωmega blocks Beta in the ÜBUNG scenario.\n\nΩmega blocks Beta.",
        "No supplier. Never mind:\n\nβ from 東京 Corp arrived.",
        "Not supplied by anyone\n\nβ from 東京 Corp arrived late.",
        "ẞtraße AG owns İİİ beta — Kelvin K owns ß.",
        "",
    ];
    let chunks = texts
        .iter()
        .enumerate()
        .map(|(i, text)| Chunk {
            id: format!("syn-{i}"),
            title: String::new(),
            text: text.to_string(),
        })
        .collect();
    (space, vetoes, chunks)
}

fn dump(label: &str, config: &SpaceType, vetoes: &[VetoRule], chunks: &[Chunk]) {
    for chunk in chunks {
        let grounded = |revision| {
            ground_chunk_with_revision(revision, &chunk.id, &chunk.text, config, vetoes)
                .into_iter()
                .map(|g| {
                    json!([
                        g.fact.source,
                        g.fact.relation,
                        g.fact.target,
                        g.trigger,
                        g.trigger_span.0,
                        g.trigger_span.1,
                        g.licensed_by_neuron,
                        g.reviewed_by
                    ])
                })
                .collect::<Vec<_>>()
        };
        let affirmed: Vec<bool> = config
            .relation_rules
            .iter()
            .flat_map(|rule| rule.when_any.iter())
            .map(|phrase| affirms_phrase(&chunk.text, phrase))
            .collect();
        let mentioned: Vec<&str> = mentions(&chunk.text, &config.entities)
            .into_iter()
            .map(|entity| entity.name.as_str())
            .collect();
        println!(
            "{}",
            json!({
                "corpus": label,
                "chunk": chunk.id,
                "v1": grounded(GroundingRevision::V1),
                "v2": grounded(GroundingRevision::V2),
                "default": ground_chunk(&chunk.id, &chunk.text, config, vetoes).len(),
                "mentions": mentioned,
                "affirmed": affirmed,
            })
        );
    }
}

fn main() {
    let root = Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/semantic-neurons"
    ));
    let speech_neurons: NeuronSet = read(&root.join("neurons/demo_policy_speech.neurons.json"));
    let crowd_neurons: NeuronSet =
        read(&root.join("generalization/crowdstrike_2024.neurons.accepted.json"));
    for (label, space, neurons, corpus) in [
        (
            "forensics-alpha",
            "space_types/digital_forensics.json",
            None,
            "chunks/digital_forensics_case_alpha.chunks.jsonl",
        ),
        (
            "forensics-bravo",
            "space_types/digital_forensics.json",
            None,
            "chunks/digital_forensics_case_bravo.chunks.jsonl",
        ),
        (
            "pharma",
            "space_types/pharma_research.json",
            None,
            "chunks/pharma_study_px101.chunks.jsonl",
        ),
        (
            "speech",
            "space_types/demo_policy_speech.json",
            Some(&speech_neurons),
            "chunks/state_of_the_union_2024.chunks.jsonl",
        ),
        (
            "crowdstrike",
            "generalization/crowdstrike_2024.space_type.json",
            Some(&crowd_neurons),
            "generalization/crowdstrike_2024.chunks.jsonl",
        ),
    ] {
        let space: SpaceType = read(&root.join(space));
        let neurons = neurons.map(|set| set.neurons.as_slice()).unwrap_or(&[]);
        let config = effective_config(&space, neurons);
        let vetoes = effective_vetoes(neurons);
        dump(label, &config, &vetoes, &chunks(&root.join(corpus)));
    }
    let (space, vetoes, chunks) = synthetic();
    dump("synthetic", &space, &vetoes, &chunks);
}
