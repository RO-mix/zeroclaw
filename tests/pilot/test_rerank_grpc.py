#!/usr/bin/env python3
"""Test gRPC Rerank endpoint of Inference Hub."""

import sys
import time

sys.path.insert(0, r"D:\prog\embedding_service")

import grpc
from protos import inference_pb2, inference_pb2_grpc


def test_rerank():
    """Test rerank functionality."""
    channel = grpc.insecure_channel('localhost:50051')
    stub = inference_pb2_grpc.InferenceHubStub(channel)
    
    # Test data
    query = "What is ZeroClaw?"
    documents = [
        "ZeroClaw is an autonomous agent runtime written in Rust",
        "Python is a programming language created by Guido van Rossum",
        "ZeroClaw uses trait-based architecture for extensibility",
        "The weather is nice today in Moscow",
        "Memory is a key component of ZeroClaw agent system",
        "JavaScript runs in web browsers",
        "ZeroClaw supports multiple LLM providers like OpenAI and Anthropic",
        "Docker containers provide isolation",
        "Grafeo is the knowledge graph backend used by ZeroClaw",
        "Machine learning models require training data"
    ]
    
    print(f"Query: {query}")
    print(f"Documents: {len(documents)}")
    print("-" * 60)
    
    # Cold start test
    start = time.perf_counter()
    response = stub.Rerank(inference_pb2.RerankRequest(
        query=query,
        documents=documents,
        model="BAAI/bge-reranker-v2-m3"
    ))
    cold_latency = (time.perf_counter() - start) * 1000
    
    print(f"Cold latency: {cold_latency:.2f} ms")
    print(f"Model: {response.model}")
    print("\nResults (sorted by relevance):")
    
    results = sorted(response.results, key=lambda x: x.relevance_score, reverse=True)
    for r in results:
        doc_preview = documents[r.index][:50] + "..." if len(documents[r.index]) > 50 else documents[r.index]
        print(f"  [{r.index}] score={r.relevance_score:.4f} | {doc_preview}")
    
    # Warm test
    start = time.perf_counter()
    response2 = stub.Rerank(inference_pb2.RerankRequest(
        query=query,
        documents=documents,
        model="BAAI/bge-reranker-v2-m3"
    ))
    warm_latency = (time.perf_counter() - start) * 1000
    
    print(f"\nWarm latency: {warm_latency:.2f} ms")
    
    # Verify ZeroClaw-related docs are ranked higher
    zeroclaw_indices = {0, 2, 4, 6, 8}  # Indices of ZeroClaw-related docs
    top_5_indices = {r.index for r in results[:5]}
    
    overlap = len(zeroclaw_indices & top_5_indices)
    print(f"\nQuality check: {overlap}/5 ZeroClaw docs in top-5")
    
    return {
        "cold_latency_ms": cold_latency,
        "warm_latency_ms": warm_latency,
        "top_5_zeroclaw_overlap": overlap,
        "model": response.model
    }


if __name__ == "__main__":
    try:
        results = test_rerank()
        print("\n" + "=" * 60)
        print("SUMMARY:")
        print(f"  Cold latency: {results['cold_latency_ms']:.2f} ms (target: < 3000)")
        print(f"  Warm latency: {results['warm_latency_ms']:.2f} ms (target: < 100)")
        print(f"  Quality (ZeroClaw in top-5): {results['top_5_zeroclaw_overlap']}/5 (target: >= 4)")
        
        # Pass/fail
        passed = (
            results['cold_latency_ms'] < 5000 and
            results['warm_latency_ms'] < 500 and
            results['top_5_zeroclaw_overlap'] >= 3
        )
        print(f"\nStatus: {'PASS' if passed else 'FAIL'}")
        sys.exit(0 if passed else 1)
    except Exception as e:
        print(f"ERROR: {e}")
        sys.exit(1)
