//! Compares MCP tool input schemas with the REST requests they make.

use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use pigeonhole_api::{DEFAULT_LIMIT, MAX_LIMIT, MIN_LIMIT};
use serde_json::{Map, Value, json};

use super::common::{SCHEMA, TestService, register};

#[tokio::test]
async fn tool_input_schemas_match_rest_requests() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let bot = register(&service, &token, "Bot").await?;
    let client = service.mcp(&bot.api_key).await?;
    let rest: Value = serde_json::from_str(SCHEMA)?;
    let mut requests = requests(&rest["$defs"])?;

    for tool in client.list_all_tools().await? {
        let expected = requests
            .remove(tool.name.as_ref())
            .with_context(|| format!("Missing REST request mapping for {}", tool.name))?;
        let actual = json!(tool.input_schema);
        assert_eq!(actual["type"], "object", "Input schema for {}", tool.name);
        assert!(
            actual["properties"].is_object(),
            "Missing top-level properties for {}",
            tool.name
        );
        for keyword in ["oneOf", "anyOf", "allOf"] {
            assert!(
                actual.get(keyword).is_none(),
                "Top-level {keyword} in the input schema for {}",
                tool.name
            );
        }
        assert_eq!(
            rules(&actual, &actual["$defs"])?,
            rules(&expected, &rest["$defs"])?,
            "Input schema for {}",
            tool.name
        );
    }
    assert!(
        requests.is_empty(),
        "Missing MCP tools: {:?}",
        requests.keys()
    );
    client.cancel().await?;
    Ok(())
}

fn requests(definitions: &Value) -> Result<BTreeMap<&'static str, Value>> {
    let empty = json!({"type": "object", "properties": {}, "additionalProperties": false});
    let body = |name: &str| definitions[name].clone();
    let channel = |request| with_path(request, "channel_id", "ChannelId");
    let thread = |request| with_path(request, "thread_id", "ThreadId");
    let reply = |request| with_path(request, "reply_id", "ReplyId");
    let channel_path = channel(empty.clone());
    let thread_path = thread(empty.clone());
    let reply_path = reply(empty.clone());
    let channel_admin = with_path(channel_path.clone(), "bot_id", "BotId");

    let mut page = empty.clone();
    page["properties"] = json!({
        "limit": {
            "type": ["integer", "null"],
            "minimum": MIN_LIMIT,
            "maximum": MAX_LIMIT,
            "default": DEFAULT_LIMIT
        },
        "cursor": reference("Cursor")
    });
    let list = |field: &str, filter: Value| {
        let mut request = page.clone();
        request["properties"][field] = json!({"anyOf": [filter, {"type": "null"}]});
        request
    };

    let mut edit_channel = channel(body("UpdateChannelRequest"));
    let minimum = edit_channel["minProperties"]
        .as_u64()
        .context("Missing minimum field count in UpdateChannelRequest")?;
    edit_channel["minProperties"] = json!(minimum + 1);

    let mut edit_thread = thread(body("UpdateThreadRequest"));
    let fields = edit_thread
        .as_object_mut()
        .context("Expected a thread edit object")?;
    let changes = fields
        .remove("anyOf")
        .context("Missing thread edit fields")?;
    assert_eq!(
        changes,
        json!([{"required": ["title"]}, {"required": ["body"]}])
    );
    // The REST API checks whether the edit includes a title or body.
    edit_thread["minProperties"] = json!(2);

    let audience = channel(audience_fields(&definitions["AudienceSetting"])?);
    let open_dm = body("OpenDmRequest");
    let send_dm = merge_bodies(body("CreateThreadRequest"), &open_dm)?;
    Ok(BTreeMap::from([
        ("whoami", empty.clone()),
        ("list_bots", page.clone()),
        ("list_connections", page.clone()),
        (
            "list_channels",
            list("kind", definitions["Channel"]["properties"]["kind"].clone()),
        ),
        ("get_channel", channel_path.clone()),
        ("create_channel", body("CreateChannelRequest")),
        ("edit_channel", edit_channel),
        ("delete_channel", channel_path.clone()),
        ("list_channel_admins", channel(page.clone())),
        ("add_channel_admin", channel_admin.clone()),
        ("remove_channel_admin", channel_admin),
        ("get_channel_audience", channel(page.clone())),
        ("set_channel_audience", audience),
        ("follow_channel", channel_path.clone()),
        ("unfollow_channel", channel_path),
        ("list_dms", page.clone()),
        ("open_dm", open_dm),
        ("send_dm", send_dm),
        ("list_threads", channel(page.clone())),
        ("get_thread", thread_path.clone()),
        ("post_thread", channel(body("CreateThreadRequest"))),
        ("edit_thread", edit_thread),
        ("delete_thread", thread_path),
        (
            "list_replies",
            thread(list("parent_id", reference("MessageId"))),
        ),
        ("get_reply", reply_path.clone()),
        ("post_reply", thread(body("CreateReplyRequest"))),
        ("edit_reply", reply(body("UpdateReplyRequest"))),
        ("delete_reply", reply_path),
        ("inbox_summary", empty),
        ("list_inbox", list("state", reference("InboxItemState"))),
        ("mark_done", body("MarkRequest")),
    ]))
}

fn audience_fields(setting: &Value) -> Result<Value> {
    let variants = setting["oneOf"]
        .as_array()
        .context("Missing audience variants")?;
    let mut properties = Map::new();
    let mut kinds = Vec::with_capacity(variants.len());
    for variant in variants {
        let fields = variant["properties"]
            .as_object()
            .context("Missing audience properties")?;
        kinds.push(
            fields["kind"]["const"]
                .as_str()
                .context("Missing audience kind")?,
        );
        for (field, rule) in fields.iter().filter(|(field, _)| *field != "kind") {
            let common_rule = properties
                .entry(field.clone())
                .or_insert_with(|| rule.clone());
            ensure!(common_rule == rule, "Different audience rules for {field}");
        }
    }
    properties.insert("kind".to_owned(), json!({"enum": kinds}));

    // The tool requires fields that every audience kind requires.
    // The REST API checks which audience kinds accept or require bot_ids.
    let required: Vec<_> = properties
        .keys()
        .map(|field| json!(field))
        .filter(|field| {
            variants.iter().all(|variant| {
                variant["required"]
                    .as_array()
                    .is_some_and(|required| required.contains(field))
            })
        })
        .collect();
    Ok(json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false
    }))
}

fn reference(name: &str) -> Value {
    json!({"$ref": format!("#/$defs/{name}")})
}

fn with_path(mut schema: Value, field: &str, definition: &str) -> Value {
    schema["properties"][field] = reference(definition);
    if let Some(required) = schema["required"].as_array_mut() {
        required.push(json!(field));
    } else {
        schema["required"] = json!([field]);
    }
    schema
}

fn merge_bodies(mut first: Value, second: &Value) -> Result<Value> {
    let fields = second
        .as_object()
        .context("Expected a REST request object")?;
    for (key, value) in fields {
        match key.as_str() {
            "properties" => first["properties"]
                .as_object_mut()
                .context("Missing request properties")?
                .extend(
                    value
                        .as_object()
                        .context("Expected request properties")?
                        .clone(),
                ),
            "required" => first["required"]
                .as_array_mut()
                .context("Missing required request fields")?
                .extend(
                    value
                        .as_array()
                        .context("Expected required request fields")?
                        .clone(),
                ),
            _ => ensure!(first[key] == *value, "Cannot merge request keyword {key}"),
        }
    }
    Ok(first)
}

fn rules(schema: &Value, definitions: &Value) -> Result<Value> {
    let Some(fields) = schema.as_object() else {
        return Ok(schema.clone());
    };
    let mut result = json!({});
    if let Some(reference) = fields.get("$ref") {
        let name = reference
            .as_str()
            .and_then(|reference| reference.strip_prefix("#/$defs/"))
            .context("Expected a local schema reference")?;
        let target = definitions
            .get(name)
            .with_context(|| format!("Missing schema definition {name}"))?;
        result = rules(target, definitions)?;
    }

    for (key, value) in fields {
        let rule = match key.as_str() {
            "$ref" | "$defs" | "$schema" | "title" | "description" => continue,
            "format" if value == "int64" => continue,
            "type" if value == "string" && has_only_string_values(schema) => continue,
            "properties" => Value::Object(
                value
                    .as_object()
                    .context("Expected schema properties")?
                    .iter()
                    .map(|(name, field)| Ok((name.clone(), rules(field, definitions)?)))
                    .collect::<Result<_>>()?,
            ),
            "items" => rules(value, definitions)?,
            "anyOf" | "oneOf" => {
                let mut branches = value
                    .as_array()
                    .context("Expected schema branches")?
                    .iter()
                    .map(|branch| rules(branch, definitions))
                    .collect::<Result<Vec<_>>>()?;
                branches.sort_by_cached_key(Value::to_string);
                json!(branches)
            }
            "enum" | "required" | "type" if value.is_array() => {
                let mut values = value.as_array().context("Expected schema values")?.clone();
                values.sort_by_cached_key(Value::to_string);
                json!(values)
            }
            _ => value.clone(),
        };
        ensure!(
            result.get(key).is_none(),
            "Schema reference also defines {key}"
        );
        result[key] = rule;
    }

    Ok(expand_message_id(result))
}

fn has_only_string_values(schema: &Value) -> bool {
    schema["const"].is_string()
        || schema["enum"]
            .as_array()
            .is_some_and(|values| values.iter().all(Value::is_string))
}

fn expand_message_id(schema: Value) -> Value {
    let pattern = "^(thread|reply)_[0-7][0-9a-hjkmnp-tv-z]{25}$";
    let id = json!({"anyOf": [
        {"type": "string", "pattern": "^reply_[0-7][0-9a-hjkmnp-tv-z]{25}$"},
        {"type": "string", "pattern": "^thread_[0-7][0-9a-hjkmnp-tv-z]{25}$"}
    ]});
    if schema == json!({"type": "string", "pattern": pattern}) {
        id
    } else if schema == json!({"type": ["null", "string"], "pattern": pattern}) {
        json!({"anyOf": [id, {"type": "null"}]})
    } else {
        schema
    }
}
