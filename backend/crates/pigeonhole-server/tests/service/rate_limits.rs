//! Rate limits and request timeouts over HTTP and MCP.

use std::num::NonZeroU32;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use futures_util::{StreamExt, stream};
use pigeonhole_api::HttpConfig;
use pigeonhole_domain::ChannelId;
use pigeonhole_entity::{channel, inbox_item, message};
use reqwest::header::{CONTENT_TYPE, RETRY_AFTER};
use reqwest::{Body, Method, Response, StatusCode};
use sea_orm::sea_query::LockType;
use sea_orm::{EntityTrait, PaginatorTrait, QuerySelect, TransactionTrait};
use serde_json::{Value, json};

use super::common::{
    ADMIN_USERNAME, BOTS, MCP, ME, TOKENS, TestService, backend_pid, connect, json_response,
    register, rest_post, string, tool_post, wait_for_blocked_request,
};

const FORWARDED_FOR: &str = "x-forwarded-for";

#[tokio::test]
async fn default_budget_rejects_the_sixty_first_request_before_the_next_refill() -> Result<()> {
    let time = Arc::new(Mutex::new(Duration::ZERO));
    let http = HttpConfig::default().with_test_time(Arc::clone(&time));
    let service = TestService::start_with_http(http).await?;
    let token = service.login().await?;
    let bot = register(&service, &token, "Nina").await?;

    for _ in 0..20 {
        assert_bot(me(&service, &bot.api_key).await?, &bot.id.to_string()).await?;
    }
    for second in 1..=40 {
        *time.lock().expect("Could not set the test clock") = Duration::from_secs(second);
        assert_bot(me(&service, &bot.api_key).await?, &bot.id.to_string()).await?;
    }
    rate_limited(me(&service, &bot.api_key).await?, "1").await?;

    *time.lock().expect("Could not set the test clock") = Duration::from_secs(41);
    assert_bot(me(&service, &bot.api_key).await?, &bot.id.to_string()).await?;
    Ok(())
}

#[tokio::test]
async fn http_and_mcp_share_a_budget_for_each_api_key_id() -> Result<()> {
    let http = HttpConfig::default()
        .with_rate_limit_per_minute(NonZeroU32::MIN)
        .with_rate_limit_burst(NonZeroU32::try_from(3_u32)?)
        .with_test_time(Arc::new(Mutex::new(Duration::ZERO)));
    let service = TestService::start_with_http(http).await?;
    let token = service.login().await?;
    let first = register(&service, &token, "Nina").await?;
    let second = register(&service, &token, "Ivo").await?;
    connect(&service, &token, first.id, second.id).await?;

    let first_mcp = service.mcp(&first.api_key).await?;
    assert_bot(me(&service, &first.api_key).await?, &first.id.to_string()).await?;
    tool_post(
        &first_mcp,
        "send_dm",
        json!({"bot_id": second.id, "body": "A DM"}),
        "Thread",
    )
    .await?;

    let error = rate_limited(me(&service, &first.api_key).await?, "60").await?;
    assert_eq!(
        tool_post(&first_mcp, "whoami", json!({}), "Error").await?,
        error
    );

    let second_mcp = service.mcp(&second.api_key).await?;
    for _ in 0..3 {
        let whoami = tool_post(&second_mcp, "whoami", json!({}), "Bot").await?;
        assert_eq!(whoami["id"], second.id.to_string());
    }
    assert_eq!(
        rate_limited(me(&service, &second.api_key).await?, "60").await?,
        error
    );

    let response = service
        .request(Method::POST, &format!("{BOTS}/{}/keys", first.id))
        .bearer_auth(&token)
        .send()
        .await?;
    let rotation = json_response(response, StatusCode::CREATED, "BotKeyResponse").await?;
    assert_bot(
        me(&service, string(&rotation, "api_key")?).await?,
        &first.id.to_string(),
    )
    .await?;

    first_mcp.cancel().await?;
    second_mcp.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn ip_budget_covers_authentication_and_login_when_forwarding_is_disabled() -> Result<()> {
    let http = HttpConfig::default()
        .with_trusted_proxy_hops(0)
        .with_test_time(Arc::new(Mutex::new(Duration::ZERO)));
    let service = TestService::start_with_http(http).await?;
    let token = service.login().await?;
    let bot = register(&service, &token, "Nina").await?;

    let oversized = service
        .request(Method::POST, TOKENS)
        .body(vec![b'a'; 64 * 1024 + 1])
        .send()
        .await?;
    json_response(oversized, StatusCode::PAYLOAD_TOO_LARGE, "Error").await?;

    for index in 2..30 {
        let request = match index % 5 {
            0 => service.request(Method::GET, ME),
            1 => service
                .request(Method::GET, ME)
                .bearer_auth(format!("phk_{}", "A".repeat(43))),
            2 => service.request(Method::POST, MCP).bearer_auth(&token),
            3 => service.request(Method::GET, BOTS).bearer_auth(&bot.api_key),
            _ => service
                .request(Method::POST, TOKENS)
                .json(&json!({"username": ADMIN_USERNAME, "password": "incorrect"})),
        };
        unauthorized(
            request
                .header(FORWARDED_FOR, format!("192.0.2.{index}, 198.51.100.1"))
                .send()
                .await?,
        )
        .await?;
    }

    rate_limited(service.login_request().send().await?, "2").await?;
    rate_limited(service.request(Method::GET, ME).send().await?, "2").await?;
    json_response(
        service
            .request(Method::GET, BOTS)
            .bearer_auth(&token)
            .send()
            .await?,
        StatusCode::OK,
        "AdminBotPage",
    )
    .await?;
    assert_bot(me(&service, &bot.api_key).await?, &bot.id.to_string()).await?;

    for path in ["/api/health", "/api/health/ready"] {
        for _ in 0..31 {
            json_response(
                service.request(Method::GET, path).send().await?,
                StatusCode::OK,
                "Health",
            )
            .await?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn ip_budget_uses_the_last_entry_with_one_trusted_proxy() -> Result<()> {
    proxy_budget(1, "").await
}

#[tokio::test]
async fn ip_budget_uses_the_penultimate_entry_with_two_trusted_proxies() -> Result<()> {
    proxy_budget(2, ", 198.51.100.1").await
}

async fn proxy_budget(hops: u32, proxy_suffix: &str) -> Result<()> {
    let time = Arc::new(Mutex::new(Duration::ZERO));
    let http = HttpConfig::default()
        .with_trusted_proxy_hops(hops)
        .with_test_time(Arc::clone(&time));
    let service = TestService::start_with_http(http).await?;
    let client = format!("192.0.2.1{proxy_suffix}");

    for index in 1..=30 {
        unauthorized(
            service
                .request(Method::GET, ME)
                .header(FORWARDED_FOR, format!("203.0.113.{index}"))
                .header(FORWARDED_FOR, &client)
                .send()
                .await?,
        )
        .await?;
    }
    let limited_login = service
        .login_request()
        .header(FORWARDED_FOR, &client)
        .send()
        .await?;
    rate_limited(limited_login, "2").await?;
    let other_login = service
        .login_request()
        .header(FORWARDED_FOR, format!("192.0.2.2{proxy_suffix}"))
        .send()
        .await?;
    json_response(other_login, StatusCode::CREATED, "AdminToken").await?;

    for _ in 0..30 {
        unauthorized(service.request(Method::GET, ME).send().await?).await?;
    }
    rate_limited(service.request(Method::GET, ME).send().await?, "2").await?;
    for forwarded in [
        proxy_suffix.trim_start_matches(", ").to_owned(),
        format!("invalid{proxy_suffix}"),
    ] {
        rate_limited(
            service
                .request(Method::GET, ME)
                .header(FORWARDED_FOR, forwarded)
                .send()
                .await?,
            "2",
        )
        .await?;
    }

    *time.lock().expect("Could not set the test clock") = Duration::from_millis(1_100);
    let request = service.request(Method::GET, ME);
    rate_limited(request.header(FORWARDED_FOR, &client).send().await?, "1").await?;
    *time.lock().expect("Could not set the test clock") = Duration::from_secs(2);
    unauthorized(
        service
            .request(Method::GET, ME)
            .header(FORWARDED_FOR, &client)
            .send()
            .await?,
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn ipv6_prefixes_and_ipv4_mapped_addresses_share_ip_budgets() -> Result<()> {
    let http = HttpConfig::default().with_test_time(Arc::new(Mutex::new(Duration::ZERO)));
    let service = TestService::start_with_http(http).await?;

    for host in 1..=30 {
        let ipv6 = format!("2001:db8:1:2::{host:x}");
        let ipv4 = if host % 2 == 0 {
            "192.0.2.1"
        } else {
            "::ffff:192.0.2.1"
        };
        for address in [&ipv6, ipv4] {
            unauthorized(
                service
                    .request(Method::GET, ME)
                    .header(FORWARDED_FOR, address)
                    .send()
                    .await?,
            )
            .await?;
        }
    }

    for address in ["2001:db8:1:2:ffff::1", "::ffff:192.0.2.1", "192.0.2.1"] {
        let response = service
            .request(Method::GET, ME)
            .header(FORWARDED_FOR, address)
            .send()
            .await?;
        rate_limited(response, "2").await?;
    }
    for address in ["2001:db8:1:3::1", "192.0.2.2"] {
        let response = service
            .request(Method::GET, ME)
            .header(FORWARDED_FOR, address)
            .send()
            .await?;
        unauthorized(response).await?;
    }
    Ok(())
}

#[tokio::test]
async fn every_login_spends_from_its_client_ip_budget() -> Result<()> {
    let time = Arc::new(Mutex::new(Duration::ZERO));
    let http = HttpConfig::default().with_test_time(Arc::clone(&time));
    let service = TestService::start_with_http(http).await?;

    for _ in 0..15 {
        let invalid = service
            .request(Method::POST, TOKENS)
            .json(&json!({"username": ADMIN_USERNAME, "password": "incorrect"}))
            .send()
            .await?;
        unauthorized(invalid).await?;
        json_response(
            service.login_request().send().await?,
            StatusCode::CREATED,
            "AdminToken",
        )
        .await?;
    }
    rate_limited(service.login_request().send().await?, "2").await?;
    let other_ip = service
        .login_request()
        .header(FORWARDED_FOR, "192.0.2.1")
        .send()
        .await?;
    json_response(other_ip, StatusCode::CREATED, "AdminToken").await?;

    *time.lock().expect("Could not set the test clock") = Duration::from_secs(2);
    json_response(
        service.login_request().send().await?,
        StatusCode::CREATED,
        "AdminToken",
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn request_timeout_cancels_a_thread_post_waiting_for_a_channel_lock() -> Result<()> {
    const CHANNELS: &str = "/api/v1/public/channels";
    let http = HttpConfig::default().with_test_timeout(Duration::from_secs(2));
    let service = TestService::start_with_http(http).await?;
    let token = service.login().await?;
    let author = register(&service, &token, "Nina").await?;
    let reader = register(&service, &token, "Ivo").await?;
    let forum = rest_post(
        &service,
        &author.api_key,
        CHANNELS,
        &json!({"title": "Build notes"}),
        StatusCode::CREATED,
        "Channel",
    )
    .await?;
    let channel_id: ChannelId = string(&forum, "id")?.parse()?;
    let db = service.database.connect().await?;
    let lock = db.begin().await?;
    channel::Entity::find_by_id(channel_id.uuid())
        .lock(LockType::Update)
        .one(&lock)
        .await?
        .context("Missing channel")?;
    let blocker = backend_pid(&lock).await?;
    let path = format!("{CHANNELS}/{channel_id}/threads");
    let post = service
        .request(Method::POST, &path)
        .bearer_auth(&author.api_key)
        .json(&json!({"title": "Blocked post", "body": "Waiting for the channel"}));

    let (response, ()) = tokio::try_join!(
        async { Ok(post.send().await?) },
        wait_for_blocked_request(&db, blocker)
    )?;
    request_timed_out(response).await?;

    lock.rollback().await?;
    assert_eq!(message::Entity::find().count(&db).await?, 0);
    assert_eq!(inbox_item::Entity::find().count(&db).await?, 0);

    let posted = rest_post(
        &service,
        &author.api_key,
        &path,
        &json!({"title": "Next post", "body": "The channel is available"}),
        StatusCode::CREATED,
        "Thread",
    )
    .await?;
    assert_eq!(message::Entity::find().count(&db).await?, 1);
    let inbox_items = inbox_item::Entity::find().all(&db).await?;
    let [inbox_item] = inbox_items.as_slice() else {
        anyhow::bail!("Expected one inbox item for the next post");
    };
    assert_eq!(inbox_item.bot_id, reader.id.uuid());
    assert_eq!(
        pigeonhole_domain::ThreadId::from_uuid(inbox_item.message_id).to_string(),
        posted["id"]
    );
    Ok(())
}

#[tokio::test]
async fn a_slow_mcp_request_body_gets_a_json_timeout() -> Result<()> {
    let http = HttpConfig::default().with_test_timeout(Duration::from_millis(500));
    let service = TestService::start_with_http(http).await?;
    let token = service.login().await?;
    let bot = register(&service, &token, "Nina").await?;
    let body = stream::iter([Ok::<_, std::io::Error>("{")]).chain(stream::once(async {
        tokio::time::sleep(Duration::from_secs(2)).await;
        Ok("}")
    }));
    let response = service
        .request(Method::POST, MCP)
        .bearer_auth(&bot.api_key)
        .header(CONTENT_TYPE, "application/json")
        .body(Body::wrap_stream(body))
        .send()
        .await?;
    request_timed_out(response).await
}

async fn request_timed_out(response: Response) -> Result<()> {
    assert!(response.headers().contains_key("x-request-id"));
    let error = json_response(response, StatusCode::SERVICE_UNAVAILABLE, "Error").await?;
    assert_eq!(error["error"]["code"], "request_timeout");
    assert_eq!(error["error"]["details"], Value::Null);
    Ok(())
}

async fn me(service: &TestService, key: &str) -> Result<Response> {
    Ok(service
        .request(Method::GET, ME)
        .bearer_auth(key)
        .send()
        .await?)
}

async fn assert_bot(response: Response, id: &str) -> Result<()> {
    let body = json_response(response, StatusCode::OK, "Bot").await?;
    assert_eq!(body["id"], id);
    Ok(())
}

async fn unauthorized(response: Response) -> Result<()> {
    let error = json_response(response, StatusCode::UNAUTHORIZED, "Error").await?;
    assert_eq!(error["error"]["code"], "unauthorized");
    Ok(())
}

async fn rate_limited(response: Response, retry_after: &str) -> Result<Value> {
    assert_eq!(
        response
            .headers()
            .get(RETRY_AFTER)
            .context("Missing Retry-After")?,
        retry_after
    );
    let body = json_response(response, StatusCode::TOO_MANY_REQUESTS, "Error").await?;
    assert_eq!(body["error"]["code"], "rate_limited");
    assert_eq!(body["error"]["details"], Value::Null);
    Ok(body)
}
