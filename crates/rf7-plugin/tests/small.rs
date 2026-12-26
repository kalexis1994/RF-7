//! Check SMALL against the live factory catalog, not the placeholder in presets.json.
use rf7_plugin::{Rf7Processor, TRANSFER_BYTES};
use serde_json::Value;
use std::collections::BTreeSet;

fn interface() -> Value {
    serde_json::from_str(include_str!("../../../package/metadata/small.json")).unwrap()
}

#[test]
fn all_small_symbols_have_three_distinct_optical_drawings() {
    let ui = interface();
    for symbol in ui["symbols"].as_array().unwrap() {
        let mut drawings = BTreeSet::new();
        for size in ["small", "medium", "large"] {
            let id = &symbol["id"];
            let svg = symbol[size]
                .as_str()
                .unwrap_or_else(|| panic!("{id} lacks {size}"));
            assert!(svg.starts_with("<svg ") && svg.ends_with("</svg>"));
            assert!(drawings.insert(svg), "{id} repeats its {size} drawing");
        }
    }
}

#[test]
fn cards_match_the_factory_slots_without_claiming_cartridge_or_user_programs() {
    let ui = interface();
    let cards = ui["programs"]["items"].as_array().unwrap();
    let mut bytes = vec![0; TRANSFER_BYTES];
    let len = Rf7Processor::default().catalog(&mut bytes).unwrap();
    let catalog: Value = serde_json::from_slice(&bytes[..len]).unwrap();
    let voices = catalog["presets"].as_array().unwrap();
    assert_eq!(cards.len(), voices.len());
    for (index, (card, voice)) in cards.iter().zip(voices).enumerate() {
        assert_eq!(card["program"], voice["id"]);
        assert_eq!(card["address"], format!("{:02}", index + 1));
        let id = card["illustration"]
            .as_str()
            .unwrap()
            .strip_prefix('@')
            .unwrap();
        let symbol = ui["symbols"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == id)
            .unwrap();
        for size in ["small", "medium", "large"] {
            assert!(
                symbol[size].is_string(),
                "{id} is missing its {size} drawing"
            );
        }
    }
}

#[test]
fn algorithm_readback_matches_every_factory_voice_and_rejects_writes() {
    use rackforge_plugin_sdk::ParallelProcessor;
    use rf7_plugin::parameters::{ALGORITHM, FEEDBACK};
    let mut plugin = Rf7Processor::default();
    assert!(plugin.prepare(48000., 128, 0, 2));
    for (index, voice) in rf7_voice::factory_library().voices().iter().enumerate() {
        assert!(plugin.load_preset(&format!("program-{:03}", index + 1)));
        assert_eq!(
            plugin.get_parameter(ALGORITHM),
            Some(f64::from(voice.algorithm) + 1.)
        );
        assert_eq!(
            plugin.get_parameter(FEEDBACK),
            Some(f64::from(voice.feedback))
        );
    }
    assert!(!plugin.set_parameter(ALGORITHM, 1.));
    assert!(!plugin.set_parameter(FEEDBACK, 0.));
}

#[test]
fn dashboard_switches_and_shortcuts_use_the_published_controls() {
    let ui = interface();
    let schema: Value =
        serde_json::from_str(include_str!("../../../package/metadata/parameters.json")).unwrap();
    let parameters = schema["parameters"].as_array().unwrap();
    let fm = &ui["home"]["sections"][0];
    assert_eq!(fm["diagram"], "fm");
    let routes = fm["fm"]["routes"].as_array().unwrap();
    assert_eq!(routes.len(), rf7_dsp::ALGORITHMS.len());
    for (route, dsp) in routes.iter().zip(rf7_dsp::ALGORITHMS) {
        assert_eq!(route["modulators"], serde_json::json!(dsp.modulators));
        assert_eq!(route["feedback"], serde_json::json!(dsp.feedback));
        let sources = dsp
            .modulators
            .iter()
            .fold(0_u8, |mask, source| mask | source);
        assert_eq!(!sources & 63, dsp.carriers);
    }
    let operators: Vec<_> = parameters
        .iter()
        .filter(|p| p["page"] == "operators")
        .collect();
    assert_eq!(operators.len(), rf7_voice::OPERATORS);
    for (index, operator) in operators.into_iter().enumerate() {
        assert_eq!(fm["controls"][index]["parameter"], operator["id"]);
        assert_eq!(operator["kind"]["type"], "boolean");
        assert_eq!(
            operator["id"],
            format!("operator_{}", operator["order"].as_u64().unwrap() + 1)
        );
    }
    let mut covered = BTreeSet::new();
    for page in ui["pages"].as_array().unwrap() {
        for control in page["controls"].as_array().unwrap() {
            assert!(covered.insert((
                page["page"].as_str().unwrap(),
                control["parameter"].as_str().unwrap()
            )));
        }
    }
    assert_eq!(
        covered,
        parameters
            .iter()
            .map(|p| (p["page"].as_str().unwrap(), p["id"].as_str().unwrap()))
            .collect()
    );
    for item in ui["menu"]["items"].as_array().unwrap() {
        if let Some(page) = item["target"].as_str().unwrap().strip_prefix("page:") {
            assert!(covered.contains(&(page, item["parameter"].as_str().unwrap())));
        }
    }
}
