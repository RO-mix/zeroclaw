# schemas/legal_schema.py
# -*- coding: utf-8 -*-
"""
Legal domain schema for court cases and legal documents.
Compatible with court_model project structure.
"""
from typing import List, Dict
from .base import GraphSchema, EntityType, RelationType, SchemaRegistry


@SchemaRegistry.register
class LegalSchema(GraphSchema):
    """
    Schema for legal/court case documents.
    Entity and relation types aligned with court_model project.
    """
    
    @property
    def name(self) -> str:
        return "legal"
    
    @property
    def entity_types(self) -> List[EntityType]:
        return [
            EntityType(
                "Person", 
                "A natural person involved in the case",
                ["role", "full_name", "birth_date", "address", "inn", "passport"],
                ["role"]
            ),
            EntityType(
                "Organization",
                "A legal entity or organization",
                ["type", "inn", "ogrn", "address", "registration_date"],
                ["type"]
            ),
            EntityType(
                "Claim",
                "A legal claim or petition",
                ["type", "amount", "currency", "basis", "status"],
                ["type"]
            ),
            EntityType(
                "Fact",
                "An established or alleged fact",
                ["date", "location", "verified", "source"],
                []
            ),
            EntityType(
                "Evidence",
                "Documentary or testimonial evidence",
                ["type", "source", "date", "reliability", "page_ref"],
                ["type"]
            ),
            EntityType(
                "LegalNorm",
                "A law, statute, or regulation",
                ["code", "article", "paragraph", "effective_date"],
                ["code", "article"]
            ),
            EntityType(
                "CourtDecision",
                "A court ruling or decision",
                ["court", "case_number", "date", "type", "outcome"],
                ["case_number"]
            ),
            EntityType(
                "ExpertOpinion",
                "An expert's conclusion or opinion",
                ["expert_name", "specialty", "date", "conclusion"],
                ["expert_name"]
            ),
            EntityType(
                "Contract",
                "A legal contract or agreement",
                ["type", "number", "date", "parties", "subject"],
                ["type"]
            ),
            EntityType(
                "MoneyTransfer",
                "A financial transaction",
                ["amount", "currency", "date", "sender", "recipient", "purpose"],
                ["amount"]
            ),
            EntityType(
                "Product",
                "A product or service in dispute",
                ["name", "type", "quantity", "price", "defect"],
                ["name"]
            ),
            EntityType(
                "Date",
                "A significant date or time period",
                ["format", "significance"],
                []
            ),
        ]
    
    @property
    def relation_types(self) -> List[RelationType]:
        return [
            RelationType(
                "CLAIMS",
                "Party makes a claim",
                ["Person", "Organization"],
                ["Claim"],
                ["basis", "date"]
            ),
            RelationType(
                "SUPPORTS",
                "Evidence supports a fact or claim",
                ["Evidence", "Fact"],
                ["Fact", "Claim"],
                ["strength", "page_ref"]
            ),
            RelationType(
                "CONTRADICTS",
                "Evidence or fact contradicts another",
                ["Evidence", "Fact", "ExpertOpinion"],
                ["Fact", "Claim", "Evidence"],
                ["reason"]
            ),
            RelationType(
                "REFERENCES",
                "Document references a legal norm",
                ["Claim", "CourtDecision", "Evidence"],
                ["LegalNorm"],
                ["context"]
            ),
            RelationType(
                "SIGNED_BY",
                "Contract or document signed by party",
                ["Contract", "Evidence"],
                ["Person", "Organization"],
                ["date", "role"]
            ),
            RelationType(
                "PAID_TO",
                "Money transfer from one party to another",
                ["Person", "Organization"],
                ["Person", "Organization"],
                ["amount", "date", "purpose"]
            ),
            RelationType(
                "RESULTED_IN",
                "Action resulted in consequence",
                ["Fact", "Contract", "MoneyTransfer"],
                ["Fact", "Claim", "CourtDecision"],
                ["date"]
            ),
            RelationType(
                "EXPERTISE_BY",
                "Expert opinion provided by expert",
                ["ExpertOpinion"],
                ["Person"],
                ["specialty"]
            ),
            RelationType(
                "CONFIRMS",
                "One element confirms another",
                ["Evidence", "ExpertOpinion", "Fact"],
                ["Fact", "Claim"],
                ["confidence"]
            ),
            RelationType(
                "PARTY_TO",
                "Entity is party to contract or case",
                ["Person", "Organization"],
                ["Contract", "CourtDecision"],
                ["role"]
            ),
            RelationType(
                "DATED",
                "Event or document has date",
                ["*"],
                ["Date"],
                []
            ),
            RelationType(
                "LOCATED_IN",
                "Entity or event location",
                ["Person", "Organization", "Fact"],
                ["Organization"],
                []
            ),
        ]
    
    def get_extraction_prompt(self) -> str:
        return """You are a legal document analyst. Extract entities and relations from court case text.

ENTITY TYPES:
- Person: parties, witnesses, judges, experts (include role: plaintiff/defendant/witness/judge/expert)
- Organization: companies, courts, government bodies (include type: LLC/JSC/court/authority)
- Claim: legal claims with type, amount, basis
- Fact: established or alleged facts with dates
- Evidence: documents, testimonies, expert reports (include type: document/testimony/expert_report)
- LegalNorm: laws, articles, regulations (include code and article number)
- CourtDecision: rulings, verdicts (include case_number)
- ExpertOpinion: expert conclusions
- Contract: agreements between parties
- MoneyTransfer: financial transactions with amounts
- Product: goods or services in dispute

RELATION TYPES:
- CLAIMS: party -> claim
- SUPPORTS: evidence/fact -> fact/claim
- CONTRADICTS: evidence/fact -> fact/claim
- REFERENCES: claim/decision -> legal_norm
- SIGNED_BY: contract -> party
- PAID_TO: party -> party (with amount)
- RESULTED_IN: action -> consequence
- EXPERTISE_BY: opinion -> expert
- CONFIRMS: evidence -> fact
- PARTY_TO: party -> contract/case

Extract ALL entities and relations. Be precise with legal terminology.

Text:
{text}

Return valid JSON:
{{"entities": [{{"name": "...", "type": "...", "properties": {{...}}}}], 
 "relations": [{{"source": "...", "target": "...", "type": "...", "properties": {{...}}}}]}}"""
    
    def build_query(self, query_type: str, **kwargs) -> str:
        namespace = kwargs.get("namespace", "")
        
        if query_type == "get_case_parties":
            return f"""
            MATCH (p:Entity {{namespace: '{namespace}'}})
            WHERE p.type IN ['Person', 'Organization']
            AND p.properties CONTAINS 'role'
            RETURN p.id, p.name, p.type, p.properties
            """
        
        elif query_type == "get_claims_with_evidence":
            return f"""
            MATCH (c:Entity {{namespace: '{namespace}', type: 'Claim'}})
            OPTIONAL MATCH (e:Entity)-[r:RELATION {{type: 'SUPPORTS'}}]->(c)
            WHERE e.type = 'Evidence'
            RETURN c.id, c.name, c.properties, collect(e) as evidence
            """
        
        elif query_type == "get_legal_norms":
            return f"""
            MATCH (n:Entity {{namespace: '{namespace}', type: 'LegalNorm'}})
            RETURN n.id, n.name, n.properties
            ORDER BY n.properties
            """
        
        elif query_type == "get_contradictions":
            return f"""
            MATCH (a:Entity {{namespace: '{namespace}'}})-[r:RELATION {{type: 'CONTRADICTS'}}]->(b:Entity)
            RETURN a.id, a.name, a.type, b.id, b.name, b.type, r.properties
            """
        
        elif query_type == "get_money_flow":
            return f"""
            MATCH (a:Entity {{namespace: '{namespace}'}})-[r:RELATION {{type: 'PAID_TO'}}]->(b:Entity)
            RETURN a.name, r.properties, b.name
            ORDER BY r.properties
            """
        
        elif query_type == "get_entity_with_relations":
            entity_id = kwargs.get("entity_id", "")
            return f"""
            MATCH (n:Entity {{id: '{entity_id}'}})
            OPTIONAL MATCH (n)-[r:RELATION]-(m:Entity)
            RETURN n, collect({{relation: r, entity: m}}) as connections
            """
        
        else:
            return f"""
            MATCH (n:Entity {{namespace: '{namespace}'}})
            RETURN n.id, n.name, n.type, n.properties
            LIMIT 100
            """
    
    def format_context(self, entities: List[Dict], relations: List[Dict]) -> str:
        lines = ["## Case Analysis\n"]
        
        parties = [e for e in entities if e.get("type") in ("Person", "Organization")]
        claims = [e for e in entities if e.get("type") == "Claim"]
        facts = [e for e in entities if e.get("type") == "Fact"]
        evidence = [e for e in entities if e.get("type") == "Evidence"]
        norms = [e for e in entities if e.get("type") == "LegalNorm"]
        
        if parties:
            lines.append("### Parties")
            for p in parties:
                role = p.get("properties", {}).get("role", "unknown")
                lines.append(f"- **{p.get('name')}** ({p.get('type')}, {role})")
        
        if claims:
            lines.append("\n### Claims")
            for c in claims:
                props = c.get("properties", {})
                amount = props.get("amount", "")
                basis = props.get("basis", "")
                lines.append(f"- {c.get('name')}: {amount} ({basis})")
        
        if facts:
            lines.append("\n### Established Facts")
            for f in facts:
                date = f.get("properties", {}).get("date", "")
                lines.append(f"- {f.get('name')} [{date}]")
        
        if evidence:
            lines.append("\n### Evidence")
            for e in evidence:
                etype = e.get("properties", {}).get("type", "document")
                lines.append(f"- [{etype}] {e.get('name')}")
        
        if norms:
            lines.append("\n### Legal Basis")
            for n in norms:
                props = n.get("properties", {})
                code = props.get("code", "")
                article = props.get("article", "")
                lines.append(f"- {code} ст. {article}: {n.get('name')}")
        
        supports = [r for r in relations if r.get("type") == "SUPPORTS"]
        contradicts = [r for r in relations if r.get("type") == "CONTRADICTS"]
        
        if supports:
            lines.append("\n### Supporting Relations")
            for r in supports:
                lines.append(f"- {r.get('source')} supports {r.get('target')}")
        
        if contradicts:
            lines.append("\n### Contradictions")
            for r in contradicts:
                lines.append(f"- {r.get('source')} contradicts {r.get('target')}")
        
        return "\n".join(lines)
