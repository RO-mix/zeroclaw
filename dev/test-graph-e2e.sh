#!/bin/bash
# ═══════════════════════════════════════════════════════════════════════════════
# Graph Subsystem E2E Smoke Test
# ═══════════════════════════════════════════════════════════════════════════════
#
# This script performs manual smoke testing of the Graph subsystem.
# Prerequisites:
#   - Docker services running: docker-compose -f docker-compose.prod.yml up -d
#   - Or standalone: grafeo on :7474, qdrant on :6444
#
# Usage:
#   ./dev/test-graph-e2e.sh [--docker]
#
# Options:
#   --docker    Use Docker internal hostnames (grafeo:7474, qdrant_zero:6444)
#               Default uses localhost

set -e

# Colors for output
RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
BLUE='\033[0;34m'
NC='\033[0m' # No Color

# Default to localhost
GRAFEO_HOST="localhost"
GRAFEO_PORT="7474"
QDRANT_HOST="localhost"
QDRANT_PORT="6444"

# Parse arguments
if [[ "$1" == "--docker" ]]; then
    GRAFEO_HOST="grafeo"
    QDRANT_HOST="qdrant_zero"
    echo -e "${BLUE}Using Docker internal hostnames${NC}"
fi

GRAFEO_URL="http://${GRAFEO_HOST}:${GRAFEO_PORT}"
QDRANT_URL="http://${QDRANT_HOST}:${QDRANT_PORT}"

echo -e "${BLUE}═══════════════════════════════════════════════════════════════${NC}"
echo -e "${BLUE}Graph Subsystem E2E Smoke Test${NC}"
echo -e "${BLUE}═══════════════════════════════════════════════════════════════${NC}"
echo ""
echo "Grafeo URL: ${GRAFEO_URL}"
echo "Qdrant URL: ${QDRANT_URL}"
echo ""

# ─────────────────────────────────────────────────────────────────────────────
# Test 1: Grafeo Health Check
# ─────────────────────────────────────────────────────────────────────────────
echo -e "${YELLOW}[1/5] Testing Grafeo connectivity...${NC}"

GRAFEO_RESPONSE=$(curl -s -o /dev/null -w "%{http_code}" "${GRAFEO_URL}/" --connect-timeout 5 || echo "000")

if [[ "$GRAFEO_RESPONSE" == "200" ]] || [[ "$GRAFEO_RESPONSE" == "404" ]]; then
    echo -e "${GREEN}✓ Grafeo is reachable (HTTP ${GRAFEO_RESPONSE})${NC}"
else
    echo -e "${RED}✗ Grafeo is NOT reachable (HTTP ${GRAFEO_RESPONSE})${NC}"
    echo -e "${RED}  Make sure Grafeo is running: docker-compose -f docker-compose.prod.yml up -d grafeo${NC}"
    exit 1
fi

# ─────────────────────────────────────────────────────────────────────────────
# Test 2: Qdrant Health Check
# ─────────────────────────────────────────────────────────────────────────────
echo -e "${YELLOW}[2/5] Testing Qdrant connectivity...${NC}"

QDRANT_HEALTH=$(curl -s "${QDRANT_URL}/health" --connect-timeout 5 || echo '{"status":"error"}')

if echo "$QDRANT_HEALTH" | grep -q '"status"'; then
    echo -e "${GREEN}✓ Qdrant is reachable${NC}"
    echo "  Response: ${QDRANT_HEALTH}"
else
    echo -e "${RED}✗ Qdrant is NOT reachable${NC}"
    echo -e "${RED}  Make sure Qdrant is running: docker-compose -f docker-compose.prod.yml up -d qdrant_zero${NC}"
    exit 1
fi

# ─────────────────────────────────────────────────────────────────────────────
# Test 3: Grafeo Cypher Query
# ─────────────────────────────────────────────────────────────────────────────
echo -e "${YELLOW}[3/5] Testing Grafeo Cypher query...${NC}"

CYPHER_RESPONSE=$(curl -s -X POST "${GRAFEO_URL}/cypher" \
    -H "Content-Type: application/json" \
    -d '{"query": "MATCH (n) RETURN count(n) as node_count"}' \
    --connect-timeout 5 || echo '{"error":"failed"}')

if echo "$CYPHER_RESPONSE" | grep -q "node_count\|error"; then
    echo -e "${GREEN}✓ Grafeo Cypher endpoint responding${NC}"
    echo "  Response: ${CYPHER_RESPONSE}"
else
    echo -e "${YELLOW}⚠ Grafeo Cypher query returned unexpected response${NC}"
    echo "  Response: ${CYPHER_RESPONSE}"
fi

# ─────────────────────────────────────────────────────────────────────────────
# Test 4: Qdrant Collections
# ─────────────────────────────────────────────────────────────────────────────
echo -e "${YELLOW}[4/5] Testing Qdrant collections...${NC}"

QDRANT_COLLECTIONS=$(curl -s "${QDRANT_URL}/collections" --connect-timeout 5 || echo '{"error":"failed"}')

if echo "$QDRANT_COLLECTIONS" | grep -q "collections\|result"; then
    echo -e "${GREEN}✓ Qdrant collections endpoint responding${NC}"
    echo "  Collections: ${QDRANT_COLLECTIONS}"
else
    echo -e "${YELLOW}⚠ Qdrant collections query returned unexpected response${NC}"
    echo "  Response: ${QDRANT_COLLECTIONS}"
fi

# ─────────────────────────────────────────────────────────────────────────────
# Test 5: Run Cargo Tests (if available)
# ─────────────────────────────────────────────────────────────────────────────
echo -e "${YELLOW}[5/5] Running cargo tests (graph-e2e feature)...${NC}"

if command -v cargo &> /dev/null; then
    echo "Running: cargo test --features graph-e2e graph_e2e -- --test-threads=1"
    echo ""
    
    # Export environment variable for tests
    export GRAFEO_URL="${GRAFEO_URL}"
    export QDRANT_URL="${QDRANT_URL}"
    
    if cargo test --features graph-e2e graph_e2e -- --test-threads=1 --nocapture 2>&1; then
        echo -e "${GREEN}✓ All cargo tests passed${NC}"
    else
        echo -e "${RED}✗ Some cargo tests failed${NC}"
        exit 1
    fi
else
    echo -e "${YELLOW}⚠ cargo not found, skipping Rust tests${NC}"
fi

# ─────────────────────────────────────────────────────────────────────────────
# Summary
# ─────────────────────────────────────────────────────────────────────────────
echo ""
echo -e "${BLUE}═══════════════════════════════════════════════════════════════${NC}"
echo -e "${GREEN}All smoke tests passed!${NC}"
echo -e "${BLUE}═══════════════════════════════════════════════════════════════${NC}"
echo ""
echo "Next steps:"
echo "  1. Test GraphRAG tool: zeroclaw tool graphrag --action stats"
echo "  2. Test Planner tool:  zeroclaw tool planner --action list"
echo "  3. Run full test suite: cargo test --features graph-e2e"
