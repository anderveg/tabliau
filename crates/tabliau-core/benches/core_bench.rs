use criterion::{criterion_group, criterion_main, Criterion};
use tabliau_core::export::export_to_zip_file;
use tabliau_core::index::SearchIndex;
use tabliau_core::model::{new_block_id, BlockKind, CanvasBlock, ShareAccess, ShareEntry};
use tabliau_core::vault::Vault;
use tempfile::tempdir;

fn bench_core(c: &mut Criterion) {
    let tmp = tempdir().unwrap();
    let vault = Vault::open_or_init(tmp.path()).unwrap();
    let nb = vault.create_container(None, "Bench").unwrap();
    vault.set_node_owner(&nb.rel_path, "boss").unwrap();

    for i in 0..50 {
        let mut created = vault.create_page(&nb.rel_path, &format!("Page {i}")).unwrap();
        let bid = new_block_id();
        created.doc.canvas.blocks.insert(
            bid.clone(),
            CanvasBlock {
                x: 0.0,
                y: 0.0,
                w: 320.0,
                h: None,
                z: 1,
                kind: BlockKind::Text { bg: None },
            },
        );
        created
            .doc
            .markdown_blocks
            .insert(bid, format!("Contenu de benchmark numéro {i}"));
        vault.save_page(&created.rel_path, &mut created.doc).unwrap();
    }
    vault
        .set_node_sharing(
            &nb.rel_path,
            vec![ShareEntry {
                username: "alice".to_string(),
                access: ShareAccess::Read,
            }],
        )
        .unwrap();

    let mut index = SearchIndex::open(&vault.index_db_path()).unwrap();
    index.rebuild(&vault).unwrap();
    let reader = SearchIndex::open_reader(&vault.index_db_path()).unwrap();

    c.bench_function("list_tree_50_pages", |b| b.iter(|| vault.list_tree().unwrap()));
    c.bench_function("search_for_user_50_pages", |b| {
        b.iter(|| reader.search_for_user("benchmark", "alice", 25).unwrap())
    });

    let out_dir = tempdir().unwrap();
    let zip_path = out_dir.path().join("bench.zip");
    c.bench_function("export_to_zip_50_pages", |b| {
        b.iter(|| export_to_zip_file(&vault, std::slice::from_ref(&nb.rel_path), &zip_path).unwrap())
    });
}

criterion_group!(benches, bench_core);
criterion_main!(benches);
