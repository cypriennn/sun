use crate::domain::{BuiltinTool, ToolSpec};
use serde_json::json;

pub fn builtin_tool_spec(tool: BuiltinTool) -> Option<ToolSpec> {
    let name = tool.name().to_owned();
    Some(match tool {
        BuiltinTool::CurrentTimestamp => ToolSpec {
            name,
            description: "Return the current UTC date, time, weekday, and Unix timestamp, plus browser-local time and time zone when available."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {}
            }),
        },
        BuiltinTool::Shared => ToolSpec {
            name,
            description: "Interact with the current chat's isolated shared folder (list, read, write, or delete files).".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["list", "read", "write", "delete"],
                        "description": "Operation to perform on the current chat's shared folder."
                    },
                    "filename": {
                        "type": "string",
                        "description": "Target file name inside the shared folder (required for read, write, delete)."
                    },
                    "content": {
                        "type": "string",
                        "description": "UTF-8 text content to write when action is 'write'."
                    }
                },
                "required": ["action"]
            }),
        },
        BuiltinTool::AskUser => ToolSpec {
            name,
            description:
                "Ask the user a clarifying question interactively and wait for their response."
                    .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "question": {
                        "type": "string",
                        "description": "Concise clarifying question for the user."
                    },
                    "options": {
                        "type": "array",
                        "items": { "type": "string" },
                        "maxItems": 6,
                        "description": "Proposed answers for single or multiple choice. Omit for text."
                    },
                    "mode": {
                        "type": "string",
                        "enum": ["single", "multiple", "text"],
                        "description": "Use single to offer one selection (the default), multiple to offer one or more selections (returned as a JSON array), or text to offer no options. The user can always type a custom answer instead."
                    }
                },
                "required": ["question"]
            }),
        },
        BuiltinTool::Search => ToolSpec {
            name,
            description:
                "Search other conversations and extracted documents within the configured search scope."
                    .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Case-insensitive search keywords."
                    }
                },
                "required": ["query"]
            }),
        },
        BuiltinTool::CurrentLocation => ToolSpec {
            name,
            description: "Request approximate browser coordinates. Use only when needed; the user must choose to share them.".to_owned(),
            parameters: json!({"type": "object", "properties": {}}),
        },
        BuiltinTool::ForkChat | BuiltinTool::SchedulePrompt => return None,
    })
}
