"""Unit tests for SchemaGraphBuilder."""
import sys
import asyncio
sys.path.insert(0, r"D:\prog\zeroclaw\services\ingestion_service")

from core.schema_graph_builder import (
    SchemaGraphBuilder,
    EnrichedEntity,
    EnrichedRelation,
    stable_id,
    _MarkdownExtractor,
    CONFIDENCE_BY_TIER,
)
from core.graph_builder import ExtractionTier


def test_stable_id_deterministic():
    a = stable_id("Component", "MultiplexMemory")
    b = stable_id("Component", "MultiplexMemory")
    assert a == b
    assert len(a) == 12


def test_stable_id_case_insensitive():
    a = stable_id("Component", "MultiplexMemory")
    b = stable_id("Component", "multiplexmemory")
    assert a == b


def test_stable_id_type_matters():
    a = stable_id("Component", "Foo")
    b = stable_id("Technology", "Foo")
    assert a != b


def test_enriched_entity_to_grafeo_dict():
    e = EnrichedEntity(
        id="abc",
        name="Test",
        label="Concept",
        namespace="ns",
        source_chunk_ids=["c1"],
        source_doc_ids=["d1"],
        description="A test",
        confidence=0.9,
        extraction_tier="rule_based",
    )
    d = e.to_grafeo_dict()
    assert d["id"] == "abc"
    assert d["source_chunk_ids"] == ["c1"]
    assert d["confidence"] == 0.9
    assert d["extraction_tier"] == "rule_based"


def test_enriched_relation_to_grafeo_dict():
    r = EnrichedRelation(
        id="a_USES_b",
        source_id="a",
        target_id="b",
        rel_type="USES",
        weight=0.8,
        confidence=0.9,
        evidence_text="A uses B for X",
        bidirectional=False,
    )
    d = r.to_grafeo_dict()
    assert d["from"] == "a"
    assert d["to"] == "b"
    assert d["type"] == "USES"
    assert d["evidence_text"] == "A uses B for X"
    assert d["bidirectional"] is False


def test_markdown_headings():
    md = "# Root\n## Child A\n### Grandchild\n## Child B"
    ext = _MarkdownExtractor()
    entities, relations = ext.extract(md, "c1", "d1", "ns")

    names = {e.name for e in entities}
    assert "Root" in names
    assert "Child A" in names
    assert "Grandchild" in names
    assert "Child B" in names

    contains_rels = [r for r in relations if r.rel_type == "CONTAINS"]
    assert len(contains_rels) >= 2


def test_markdown_inline_code():
    md = "We use `MultiplexMemory` and `QdrantMemory` here."
    ext = _MarkdownExtractor()
    entities, _ = ext.extract(md, "c1", "d1", "ns")

    names = {e.name for e in entities}
    assert "MultiplexMemory" in names
    assert "QdrantMemory" in names
    for e in entities:
        if e.name == "MultiplexMemory":
            assert e.label == "Component"
            assert e.extraction_tier == "markdown_code"


def test_markdown_list_items():
    md = "- Qdrant for vector search\n- SQLite for persistence\n- ab"
    ext = _MarkdownExtractor()
    entities, _ = ext.extract(md, "c1", "d1", "ns")

    names = {e.name for e in entities}
    assert "Qdrant for vector search" in names
    assert "SQLite for persistence" in names
    assert "ab" not in names  # too short


def test_code_block_language_extraction():
    md = "```rust\nfn main() {}\n```\n```python\nprint('hi')\n```"
    ext = _MarkdownExtractor()
    entities, _ = ext.extract(md, "c1", "d1", "ns")

    names = {e.name for e in entities}
    assert "rust" in names
    assert "python" in names


def test_inline_code_no_newline():
    md = "```rust\nfn main() {}\n```"
    ext = _MarkdownExtractor()
    entities, _ = ext.extract(md, "c1", "d1", "ns")

    for e in entities:
        assert "\n" not in e.name, f"Entity name contains newline: {e.name!r}"


def test_schema_graph_builder_extract():
    sgb = SchemaGraphBuilder(namespace="test")
    md = "# Architecture\n## Memory\nUses `MultiplexMemory` for aggregation.\n- Qdrant vector search"

    ents, rels, tier = asyncio.run(sgb.extract(md, "c1", "d1"))
    assert len(ents) > 0
    assert any(e.name == "MultiplexMemory" for e in ents)
    assert any(e.name == "Architecture" for e in ents)


def test_schema_graph_builder_to_json():
    sgb = SchemaGraphBuilder(namespace="test")
    md = "# Architecture\n## Memory\nUses `MultiplexMemory`."

    ents, rels, _ = asyncio.run(sgb.extract(md, "c1", "d1"))
    j = sgb.to_graph_extraction_json(ents, rels)

    assert "nodes" in j
    assert "edges" in j
    assert len(j["nodes"]) == len(ents)

    for node in j["nodes"]:
        assert "id" in node
        assert "name" in node
        assert "label" in node
        assert "source_chunk_ids" in node
        assert "confidence" in node


def test_register_custom_type():
    sgb = SchemaGraphBuilder(namespace="test")
    sgb.register_type(
        "LegalNorm",
        patterns=[r"\bstatute\s+\d+"],
        parent_type="Law",
        default_properties={"domain": "legal"},
    )

    text = "According to statute 42, the defendant must comply."
    ents, rels, _ = asyncio.run(sgb.extract(text, "c1", "d1"))

    legal_ents = [e for e in ents if e.label == "LegalNorm"]
    assert len(legal_ents) == 1
    assert legal_ents[0].properties.get("domain") == "legal"

    is_a_rels = [r for r in rels if r.rel_type == "IS_A"]
    assert len(is_a_rels) >= 1


def test_dedup_across_chunks():
    sgb = SchemaGraphBuilder(namespace="test")
    md1 = "Uses `MultiplexMemory` for storage."
    md2 = "The `MultiplexMemory` module handles aggregation."

    ents1, _, _ = asyncio.run(sgb.extract(md1, "c1", "d1"))
    ents2, _, _ = asyncio.run(sgb.extract(md2, "c2", "d1"))

    mm1 = [e for e in ents1 if e.name == "MultiplexMemory"]
    mm2 = [e for e in ents2 if e.name == "MultiplexMemory"]
    assert len(mm1) == 1
    assert len(mm2) == 1
    assert mm1[0].id == mm2[0].id  # same stable ID


if __name__ == "__main__":
    tests = [v for k, v in sorted(globals().items()) if k.startswith("test_")]
    passed = 0
    failed = 0
    for test in tests:
        try:
            test()
            print(f"  [OK] {test.__name__}")
            passed += 1
        except Exception as ex:
            print(f"  [FAIL] {test.__name__}: {ex}")
            failed += 1

    print(f"\n{passed} passed, {failed} failed")
    sys.exit(1 if failed else 0)
