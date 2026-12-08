//! Grounding benchmark: throughput of `ground_chunk` as vetoes scale, the
//! gate advisor over the same corpus, and the draft final pass (the
//! cross-document trigger specificity check) over a synthetic corpus.
//! Run: cargo run --release -p cognigraph-construct --example grounding_bench

use std::path::Path;
use std::time::Instant;

use cognigraph_construct::*;

fn main() -> anyhow::Result<()> {
    let dir = Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/semantic-neurons/generalization"
    ));
    let space: SpaceType = serde_json::from_str(&std::fs::read_to_string(
        dir.join("crowdstrike_2024.space_type.json"),
    )?)?;
    let set: NeuronSet = serde_json::from_str(&std::fs::read_to_string(
        dir.join("crowdstrike_2024.neurons.accepted.json"),
    )?)?;
    let config = effective_config(&space, &set.neurons);
    let base_chunks: Vec<Chunk> =
        std::fs::read_to_string(dir.join("crowdstrike_2024.chunks.jsonl"))?
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
    // Replicate to 4000 chunks for stable timing.
    let chunks: Vec<Chunk> = (0..100)
        .flat_map(|i| {
            base_chunks.iter().map(move |c| Chunk {
                id: format!("{}-{i}", c.id),
                title: c.title.clone(),
                text: c.text.clone(),
            })
        })
        .collect();

    println!(
        "corpus: {} chunks, {} relation rules",
        chunks.len(),
        config.relation_rules.len()
    );

    // Synthetic vetoes: triple-scoped on the config's rules, phrases that
    // never match (worst case: every veto is checked, none short-circuits).
    let synthetic_vetoes = |count: usize| -> Vec<VetoRule> {
        (0..count)
            .map(|i| {
                let rule = &config.relation_rules[i % config.relation_rules.len()];
                VetoRule {
                    source: rule.source.clone(),
                    relation: rule.relation.clone(),
                    target: rule.target.clone(),
                    when_any: vec![format!("veto-phrase-that-never-appears-{i}")],
                }
            })
            .collect()
    };

    for veto_count in [0usize, 8, 64] {
        let vetoes = synthetic_vetoes(veto_count);
        // Warm-up + best-of-5 (matches the workspace's benchmark habit).
        let mut best = f64::MAX;
        let mut grounded = 0usize;
        for _ in 0..5 {
            let start = Instant::now();
            grounded = chunks
                .iter()
                .map(|c| ground_chunk(&c.id, &c.text, &config, &vetoes).len())
                .sum();
            best = best.min(start.elapsed().as_secs_f64() * 1000.0);
        }
        println!(
            "vetoes={veto_count:>3}  {:>8.2} ms / {} chunks  ({:.1} µs/chunk, {grounded} facts)",
            best,
            chunks.len(),
            best * 1000.0 / chunks.len() as f64
        );
    }

    // The same corpus through one plan compiled for the run, as ingest,
    // derivation and materialization ground.
    let plan = GroundingPlan::new(GroundingRevision::default(), &config, &[]);
    let mut best = f64::MAX;
    let mut grounded = 0usize;
    for _ in 0..5 {
        let start = Instant::now();
        grounded = chunks
            .iter()
            .map(|c| plan.ground(&c.id, &PreparedText::new(&c.text)).len())
            .sum();
        best = best.min(start.elapsed().as_secs_f64() * 1000.0);
    }
    println!(
        "planned      {best:>8.2} ms / {} chunks  ({:.1} µs/chunk, {grounded} facts)",
        chunks.len(),
        best * 1000.0 / chunks.len() as f64
    );

    // The gate advisor grounds every chunk under four gate variants.
    let advisor_chunks = &chunks[..1000];
    let mut best = f64::MAX;
    let mut advised = 0usize;
    for _ in 0..5 {
        let start = Instant::now();
        advised = advise_gates(&space, &set.neurons, advisor_chunks)
            .rules
            .len();
        best = best.min(start.elapsed().as_secs_f64() * 1000.0);
    }
    println!(
        "advise_gates  {best:>8.2} ms / {} chunks  ({advised} rules advised)",
        advisor_chunks.len()
    );

    // Draft final pass: 40 documents of 10 chunks, 60 rules of 4 triggers.
    // Each rule's source is named in two documents and its triggers occur
    // only there, so every trigger is kept and every foreign chunk is checked
    // for every trigger (the worst case: `any` never stops early).
    let (draft, documents) = synthetic_draft(40, 10, 60, 4);
    let mut best = f64::MAX;
    let mut kept = 0usize;
    for _ in 0..5 {
        let mut space = draft.clone();
        let mut skips = Vec::new();
        let start = Instant::now();
        finalize_draft(&mut space, &documents, &mut skips);
        best = best.min(start.elapsed().as_secs_f64() * 1000.0);
        kept = space.relation_rules.iter().map(|r| r.when_any.len()).sum();
    }
    println!(
        "finalize_draft {best:>7.2} ms / {} documents x {} chunks, {} rules  ({kept} triggers kept)",
        documents.len(),
        documents[0].len(),
        draft.relation_rules.len()
    );
    Ok(())
}

fn synthetic_draft(
    documents: usize,
    chunks: usize,
    rules: usize,
    triggers: usize,
) -> (SpaceType, Vec<Vec<Chunk>>) {
    let entity = |name: String| EntityDef {
        name,
        entity_type: "substance".into(),
        aliases: Vec::new(),
    };
    let relation_rules: Vec<RelationRule> = (0..rules)
        .map(|r| RelationRule {
            source: format!("Source{r}"),
            relation: format!("REL_{r}"),
            target: format!("Target{r}"),
            when_any: (0..triggers).map(|t| format!("verb{r}x{t}")).collect(),
            require_in_sentence: Vec::new(),
            trigger_provenance: Default::default(),
        })
        .collect();
    let entities = (0..rules)
        .flat_map(|r| [entity(format!("Source{r}")), entity(format!("Target{r}"))])
        .collect();
    let filler = "The label describes dosage, storage and handling in plain prose, \
                  and none of it is specific to any one rule of this draft. ";
    let corpus = (0..documents)
        .map(|d| {
            // Rules whose source this document names: r with r % documents == d
            // or (r + 1) % documents == d.
            let named: Vec<usize> = (0..rules)
                .filter(|r| r % documents == d || (r + 1) % documents == d)
                .collect();
            (0..chunks)
                .map(|c| {
                    let mut text = filler.repeat(4);
                    for r in &named {
                        text.push_str(&format!("Source{r} verb{r}x{} Target{r}. ", c % triggers));
                    }
                    Chunk {
                        id: format!("d{d}-c{c}"),
                        title: String::new(),
                        text,
                    }
                })
                .collect()
        })
        .collect();
    (
        SpaceType {
            id: "draft-bench".into(),
            name: "draft-bench".into(),
            version: 1,
            description: String::new(),
            entities,
            relation_rules,
        },
        corpus,
    )
}
