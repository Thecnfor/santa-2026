use santa_core::load_puzzles;
use santa_sched::schedule_value_set;
use std::path::Path;
fn main() {
    let puzzles = load_puzzles(Path::new("data/raw/puzzles.csv"), Some(Path::new("data/meta/families.csv"))).unwrap();
    let p = puzzles.iter().find(|p| p.id == "scored_0009").unwrap();
    let vals: Vec<u64> = vec![10,100,400,404,808,803,50,753,608424,608474,567009,567109,245803296,2458032960,2703836256,6,24,608418,14602032,608448,1216848,29204352,28595928,28595918,29204452,7301113];
    match schedule_value_set(p, &vals, 4000, 42) {
        Ok(res) => println!("OK len={} peak={}", res.program.len(), res.peak_registers),
        Err(e) => println!("ERR: {e}"),
    }
}
