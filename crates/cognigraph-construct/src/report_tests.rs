use super::*;

fn space() -> SpaceType {
    serde_json::from_value(serde_json::json!({
        "id": "supply",
        "entities": [
            {"name": "Acme", "type": "company", "aliases": []},
            {"name": "DataCloud", "type": "product", "aliases": []},
        ],
        "relation_rules": [{
            "source": "Acme", "relation": "SUPPLIES", "target": "DataCloud",
            "when_any": ["supplies"],
        }],
    }))
    .unwrap()
}

fn chunks() -> Vec<Chunk> {
    [
        "Acme supplies DataCloud.",
        "Acme delivers DataCloud. A recall followed.",
    ]
    .into_iter()
    .enumerate()
    .map(|(index, text)| Chunk {
        id: format!("c{index}"),
        title: String::new(),
        text: text.into(),
    })
    .collect()
}

fn neuron(index: usize) -> Neuron {
    let blocker = index % 3 == 2;
    Neuron {
        id: format!("n{index:03}"),
        kind: if blocker {
            NeuronKind::RelationBlocker
        } else {
            NeuronKind::RelationHint
        },
        status: NeuronStatus::Accepted,
        source: "Acme".into(),
        relation: "SUPPLIES".into(),
        target: "DataCloud".into(),
        triggers: vec![if blocker { "recall" } else { "delivers" }.into()],
        ..Neuron::default()
    }
}

/// How many times `graduation_report` grounds the whole corpus.
fn corpus_passes(neurons: &[Neuron]) -> usize {
    CORPUS_PASSES.with(|passes| passes.set(0));
    let candidates = graduation_report(&space(), neurons, &chunks());
    assert!(!neurons.is_empty() || candidates.is_empty());
    CORPUS_PASSES.with(std::cell::Cell::get)
}

#[test]
fn graduation_grounds_the_corpus_a_fixed_number_of_times() {
    let one = corpus_passes(&[neuron(0)]);
    let many: Vec<Neuron> = (0..60).map(neuron).collect();
    assert_eq!(corpus_passes(&many), one);
    assert_eq!(corpus_passes(&[]), one);
    assert!(one <= 2, "{one}");
}
