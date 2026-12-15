#[path = "../../../tools/measure/allocations.rs"]
mod allocations;

use flit_core::preview::{FolderSummary, FOLDER_ROWS};
use flit_core::query_attrs::FacetCounts;

#[test]
fn long_ascii_extensions_use_one_key_allocation_per_new_type() {
    const N: usize = 4096;
    for len in [24, 25, 32] {
        let prefix = "A".repeat(len - 4);
        let names: Vec<_> = (0..N).map(|id| format!("n.{prefix}{id:04}")).collect();
        let mut facets = FacetCounts::default();
        let mut folder = FolderSummary::default();
        let (search, _) = allocations::count(|| {
            for name in &names {
                facets.add(name.as_bytes(), Default::default(), 0);
            }
        });
        let (preview, _) = allocations::count(|| {
            for name in &names {
                folder.add(name.as_bytes(), false, false, 1, 0);
            }
        });
        assert!(search < N + 64 && preview < N + FOLDER_ROWS + 64, "{len} bytes: {search} facet and {preview} preview allocations");
        let types = folder.finish(true).types;
        assert_eq!(facets.finish().extensions[..5], types);
        assert_eq!(types[0], (format!("{}0000", prefix.to_ascii_lowercase()), 1));
    }
}
