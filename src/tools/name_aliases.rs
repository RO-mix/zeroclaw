//! Canonical tool names for LLM tool-call aliases (GLM-style, dotted names, etc.).

/// Map tool name aliases from various LLM providers to ZeroClaw tool names.
/// Handles variations like `fileread` → `file_read`, `bash` → `shell`, etc.
pub(crate) fn map_tool_name_alias(tool_name: &str) -> &str {
    match tool_name {
        // Shell variations (including GLM aliases that map to shell)
        "shell" | "bash" | "sh" | "exec" | "command" | "cmd" | "browser_open" | "browser"
        | "web_search" => "shell",
        // Messaging variations
        "send_message" | "sendmessage" => "message_send",
        // File tool variations
        "fileread" | "file_read" | "readfile" | "read_file" | "file" => "file_read",
        "filewrite" | "file_write" | "writefile" | "write_file" => "file_write",
        "filelist" | "file_list" | "listfiles" | "list_files" => "file_list",
        // Memory variations
        "memoryrecall" | "memory_recall" | "recall" | "memrecall" => "memory_recall",
        "memorystore" | "memory_store" | "store" | "memstore" => "memory_store",
        "memoryforget" | "memory_forget" | "forget" | "memforget" => "memory_forget",
        // Honcho cognitive API tools
        "honcho.retrieve" | "HonchoRetrieve" | "honcho_retrieve" => "honcho_retrieve",
        "honcho.workspaces_list" | "honcho_list_workspaces" => "honcho_workspaces_list",
        // HTTP variations
        "http_request" | "http" | "fetch" | "curl" | "wget" => "http_request",
        _ => tool_name,
    }
}

#[cfg(test)]
mod tests {
    use super::map_tool_name_alias;

    #[test]
    fn honcho_aliases_resolve() {
        assert_eq!(map_tool_name_alias("honcho.retrieve"), "honcho_retrieve");
        assert_eq!(map_tool_name_alias("HonchoRetrieve"), "honcho_retrieve");
        assert_eq!(map_tool_name_alias("honcho_retrieve"), "honcho_retrieve");
        assert_eq!(
            map_tool_name_alias("honcho.workspaces_list"),
            "honcho_workspaces_list"
        );
        assert_eq!(
            map_tool_name_alias("honcho_list_workspaces"),
            "honcho_workspaces_list"
        );
    }
}
