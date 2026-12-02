//! Checks standard `TypeID` vectors and the prefixes used by pigeonhole.

use pigeonhole_domain::{BotId, ChannelId, ReplyId, ThreadId};
use serde::Deserialize;
use type_safe_id::{DynamicType, Error, TypeSafeId};
use uuid::Uuid;

#[derive(Deserialize)]
struct Valid {
    name: String,
    typeid: String,
    prefix: String,
    uuid: String,
}

#[derive(Deserialize)]
struct Invalid {
    name: String,
    typeid: String,
}

#[test]
fn typeid_round_trips_valid_vectors() -> Result<(), Box<dyn std::error::Error>> {
    let vectors: Vec<Valid> = serde_yaml_ng::from_str(include_str!("typeid/valid.yml"))?;
    for vector in vectors {
        let id: TypeSafeId<DynamicType> = vector.typeid.parse()?;
        let uuid = Uuid::parse_str(&vector.uuid)?;
        assert_eq!(id.type_prefix(), vector.prefix, "{}", vector.name);
        assert_eq!(id.uuid(), uuid, "{}", vector.name);
        let prefix = DynamicType::new(&vector.prefix)?;
        let encoded = TypeSafeId::from_type_and_uuid(prefix, uuid);
        assert_eq!(encoded.to_string(), vector.typeid, "{}", vector.name);
    }
    Ok(())
}

#[test]
fn typeid_rejects_invalid_vectors() -> Result<(), Box<dyn std::error::Error>> {
    let vectors: Vec<Invalid> = serde_yaml_ng::from_str(include_str!("typeid/invalid.yml"))?;
    for vector in vectors {
        assert!(
            vector.typeid.parse::<TypeSafeId<DynamicType>>().is_err(),
            "{}",
            vector.name
        );
    }
    Ok(())
}

#[test]
fn pigeonhole_ids_use_uuid_v7_and_require_their_prefix() -> Result<(), Box<dyn std::error::Error>> {
    let bot_id = BotId::new();
    let bot_text = bot_id.to_string();
    assert_eq!(bot_id.uuid().get_version_num(), 7);
    assert_eq!(bot_text.parse::<BotId>()?, bot_id);
    assert_eq!(bot_id.type_prefix(), "bot");

    let channel_id = ChannelId::from_uuid(bot_id.uuid());
    let thread_id = ThreadId::from_uuid(bot_id.uuid());
    let reply_id = ReplyId::from_uuid(bot_id.uuid());
    assert!(matches!(
        bot_text.parse::<ChannelId>(),
        Err(Error::IncorrectType { .. })
    ));
    assert!(matches!(
        bot_text.parse::<ThreadId>(),
        Err(Error::IncorrectType { .. })
    ));
    assert!(matches!(
        bot_text.parse::<ReplyId>(),
        Err(Error::IncorrectType { .. })
    ));
    for text in [
        channel_id.to_string(),
        thread_id.to_string(),
        reply_id.to_string(),
    ] {
        assert!(matches!(
            text.parse::<BotId>(),
            Err(Error::IncorrectType { .. })
        ));
    }
    Ok(())
}
