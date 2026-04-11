# schemas/base.py
# -*- coding: utf-8 -*-
"""
Pluggable graph schema system.
Allows domain-specific entity types and relation types.
"""
from abc import ABC, abstractmethod
from typing import List, Dict, Any, Optional, Set, Type
from dataclasses import dataclass


@dataclass
class EntityType:
    name: str
    description: str
    properties: List[str]
    required_properties: List[str] = None
    
    def __post_init__(self):
        if self.required_properties is None:
            self.required_properties = []


@dataclass
class RelationType:
    name: str
    description: str
    source_types: List[str]
    target_types: List[str]
    properties: List[str] = None
    
    def __post_init__(self):
        if self.properties is None:
            self.properties = []


class GraphSchema(ABC):
    """Base class for domain-specific graph schemas."""
    
    @property
    @abstractmethod
    def name(self) -> str:
        """Schema identifier (e.g., 'legal', 'medical', 'financial')."""
        pass
    
    @property
    @abstractmethod
    def entity_types(self) -> List[EntityType]:
        """List of entity types supported by this schema."""
        pass
    
    @property
    @abstractmethod
    def relation_types(self) -> List[RelationType]:
        """List of relation types supported by this schema."""
        pass
    
    @property
    def entity_type_names(self) -> Set[str]:
        return {et.name for et in self.entity_types}
    
    @property
    def relation_type_names(self) -> Set[str]:
        return {rt.name for rt in self.relation_types}
    
    def get_entity_type(self, name: str) -> Optional[EntityType]:
        for et in self.entity_types:
            if et.name == name:
                return et
        return None
    
    def get_relation_type(self, name: str) -> Optional[RelationType]:
        for rt in self.relation_types:
            if rt.name == name:
                return rt
        return None
    
    @abstractmethod
    def get_extraction_prompt(self) -> str:
        """Return LLM prompt for entity extraction specific to this schema."""
        pass
    
    @abstractmethod
    def build_query(self, query_type: str, **kwargs) -> str:
        """Build a Cypher query for common operations."""
        pass
    
    @abstractmethod
    def format_context(self, entities: List[Dict], relations: List[Dict]) -> str:
        """Format extracted graph data into structured context for LLM."""
        pass


class SchemaRegistry:
    """Registry for graph schemas."""
    
    _schemas: Dict[str, Type[GraphSchema]] = {}
    _instances: Dict[str, GraphSchema] = {}
    
    @classmethod
    def register(cls, schema_class: Type[GraphSchema]):
        """Register a schema class."""
        instance = schema_class()
        cls._schemas[instance.name] = schema_class
        cls._instances[instance.name] = instance
        return schema_class
    
    @classmethod
    def get(cls, name: str) -> Optional[GraphSchema]:
        """Get a schema instance by name."""
        return cls._instances.get(name)
    
    @classmethod
    def list_schemas(cls) -> List[str]:
        """List all registered schema names."""
        return list(cls._schemas.keys())
    
    @classmethod
    def get_or_default(cls, name: str) -> GraphSchema:
        """Get schema by name, falling back to default if not found."""
        schema = cls.get(name)
        if schema is None:
            schema = cls.get("default")
        if schema is None:
            raise ValueError(f"Schema '{name}' not found and no default schema registered")
        return schema


class DefaultSchema(GraphSchema):
    """Default generic schema for any domain."""
    
    @property
    def name(self) -> str:
        return "default"
    
    @property
    def entity_types(self) -> List[EntityType]:
        return [
            EntityType("Person", "A person or individual", ["role", "title"]),
            EntityType("Organization", "A company, institution, or group", ["type", "location"]),
            EntityType("Location", "A geographic location", ["type", "coordinates"]),
            EntityType("Date", "A date or time period", ["format"]),
            EntityType("Document", "A document or file", ["type", "source"]),
            EntityType("Event", "An event or occurrence", ["date", "location"]),
            EntityType("Concept", "An abstract concept or topic", ["category"]),
        ]
    
    @property
    def relation_types(self) -> List[RelationType]:
        return [
            RelationType("RELATED_TO", "Generic relation", ["*"], ["*"]),
            RelationType("MENTIONS", "One entity mentions another", ["*"], ["*"]),
            RelationType("WORKS_FOR", "Employment relation", ["Person"], ["Organization"]),
            RelationType("LOCATED_IN", "Location relation", ["*"], ["Location"]),
            RelationType("DATED", "Temporal relation", ["*"], ["Date"]),
            RelationType("PART_OF", "Containment relation", ["*"], ["*"]),
        ]
    
    def get_extraction_prompt(self) -> str:
        return """Extract entities and relations from the text.
Entity types: Person, Organization, Location, Date, Document, Event, Concept
Relation types: RELATED_TO, MENTIONS, WORKS_FOR, LOCATED_IN, DATED, PART_OF

Return JSON:
{"entities": [{"name": "...", "type": "...", "properties": {}}], 
 "relations": [{"source": "...", "target": "...", "type": "..."}]}

Text: {text}"""
    
    def build_query(self, query_type: str, **kwargs) -> str:
        namespace = kwargs.get("namespace", "")
        
        if query_type == "get_all_entities":
            return f"""
            MATCH (n:Entity {{namespace: '{namespace}'}})
            RETURN n.id, n.name, n.type, n.properties
            LIMIT 1000
            """
        elif query_type == "get_related":
            entity_id = kwargs.get("entity_id", "")
            return f"""
            MATCH (n:Entity {{id: '{entity_id}'}})-[r]-(m:Entity)
            RETURN n, r, m
            """
        else:
            return ""
    
    def format_context(self, entities: List[Dict], relations: List[Dict]) -> str:
        lines = ["## Extracted Knowledge\n"]
        
        if entities:
            lines.append("### Entities")
            for e in entities:
                lines.append(f"- **{e.get('name')}** ({e.get('type')})")
        
        if relations:
            lines.append("\n### Relations")
            for r in relations:
                lines.append(f"- {r.get('source')} --[{r.get('type')}]--> {r.get('target')}")
        
        return "\n".join(lines)


SchemaRegistry.register(DefaultSchema)
