use std::fmt::Display;

use marka_i18n::{Msg, trf};
use smol::channel::Sender;
use zbus::zvariant::{ObjectPath, OwnedObjectPath};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentRequest {
    Confirmation { passkey: u32 },
    PinCode,
    Passkey,
    DisplayPinCode { pin: String },
    DisplayPasskey { passkey: u32, entered: u16 },
    Authorization,
    AuthorizeService { uuid: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromptKind {
    Confirm { passkey: u32 },
    EnterPin,
    EnterPasskey,
    DisplayPin { pin: String },
    DisplayPasskey { passkey: u32, entered: u16 },
}

impl PromptKind {
    pub fn needs_reply(&self) -> bool {
        matches!(
            self,
            PromptKind::Confirm { .. } | PromptKind::EnterPin | PromptKind::EnterPasskey
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Prompt(PromptKind),
    Ask,
    Accept,
    Reject,
    Ignore,
}

/// A pairing we started ourselves ("ours") gets an in-page prompt; anything else is unsolicited.
pub fn decide(
    req: &AgentRequest,
    device: &ObjectPath<'_>,
    pending_pair: Option<&ObjectPath<'_>>,
    trusted: bool,
) -> Decision {
    if let AgentRequest::AuthorizeService { .. } = req {
        return if trusted {
            Decision::Accept
        } else {
            Decision::Ask
        };
    }
    let ours = pending_pair.is_some_and(|p| p == device);
    match (req, ours) {
        (AgentRequest::Confirmation { passkey }, true) => {
            Decision::Prompt(PromptKind::Confirm { passkey: *passkey })
        }
        (AgentRequest::PinCode, true) => Decision::Prompt(PromptKind::EnterPin),
        (AgentRequest::Passkey, true) => Decision::Prompt(PromptKind::EnterPasskey),
        (AgentRequest::DisplayPinCode { pin }, true) => {
            Decision::Prompt(PromptKind::DisplayPin { pin: pin.clone() })
        }
        (AgentRequest::DisplayPasskey { passkey, entered }, true) => {
            Decision::Prompt(PromptKind::DisplayPasskey {
                passkey: *passkey,
                entered: *entered,
            })
        }
        (AgentRequest::Authorization, true) => Decision::Accept,
        (AgentRequest::Confirmation { .. } | AgentRequest::Authorization, false) => Decision::Ask,
        (AgentRequest::PinCode | AgentRequest::Passkey, false) => Decision::Reject,
        (AgentRequest::DisplayPinCode { .. } | AgentRequest::DisplayPasskey { .. }, false) => {
            Decision::Ignore
        }
        (AgentRequest::AuthorizeService { .. }, _) => unreachable!("handled above"),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromptReply {
    Accept,
    Pin(String),
    Passkey(u32),
    Cancel,
}

pub struct Prompt {
    pub device: OwnedObjectPath,
    pub kind: PromptKind,
    reply: Option<Sender<PromptReply>>,
}

impl Prompt {
    pub fn new(
        device: OwnedObjectPath,
        kind: PromptKind,
        reply: Option<Sender<PromptReply>>,
    ) -> Prompt {
        Prompt {
            device,
            kind,
            reply,
        }
    }

    pub fn answer(self, r: PromptReply) {
        if let Some(tx) = self.reply {
            let _ = tx.try_send(r);
        }
    }
}

pub enum AgentEvent {
    Prompt(Prompt),
    /// Drops any prompt for that device.
    Clear(OwnedObjectPath),
    Released,
}

pub fn ask_body(req: &AgentRequest, alias: &str) -> String {
    let alias: (&str, &dyn Display) = ("alias", &alias);
    match req {
        AgentRequest::Confirmation { passkey } => {
            let passkey = format!("{passkey:06}");
            trf(Msg::BluezWantsPairPasskey, &[alias, ("passkey", &passkey)])
        }
        AgentRequest::AuthorizeService { .. } => trf(Msg::BluezWantsService, &[alias]),
        AgentRequest::Authorization => trf(Msg::BluezWantsConnect, &[alias]),
        _ => trf(Msg::BluezWantsPair, &[alias]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> ObjectPath<'_> {
        ObjectPath::try_from(s).unwrap()
    }

    const A: &str = "/org/bluez/hci0/dev_AA";
    const B: &str = "/org/bluez/hci0/dev_BB";

    fn requests() -> Vec<AgentRequest> {
        vec![
            AgentRequest::Confirmation { passkey: 123456 },
            AgentRequest::PinCode,
            AgentRequest::Passkey,
            AgentRequest::DisplayPinCode { pin: "0000".into() },
            AgentRequest::DisplayPasskey {
                passkey: 42,
                entered: 3,
            },
        ]
    }

    #[test]
    fn ours_prompts() {
        let kinds = [
            PromptKind::Confirm { passkey: 123456 },
            PromptKind::EnterPin,
            PromptKind::EnterPasskey,
            PromptKind::DisplayPin { pin: "0000".into() },
            PromptKind::DisplayPasskey {
                passkey: 42,
                entered: 3,
            },
        ];
        for (req, kind) in requests().iter().zip(kinds) {
            assert_eq!(
                decide(req, &p(A), Some(&p(A)), false),
                Decision::Prompt(kind)
            );
        }
    }

    #[test]
    fn ours_authorization_accepts() {
        assert_eq!(
            decide(&AgentRequest::Authorization, &p(A), Some(&p(A)), false),
            Decision::Accept
        );
    }

    #[test]
    fn unsolicited_confirmation_asks() {
        let req = AgentRequest::Confirmation { passkey: 1 };
        assert_eq!(decide(&req, &p(A), None, false), Decision::Ask);
    }

    #[test]
    fn unsolicited_authorization_asks() {
        assert_eq!(
            decide(&AgentRequest::Authorization, &p(A), None, false),
            Decision::Ask
        );
    }

    #[test]
    fn unsolicited_typed_input_rejects() {
        for req in [AgentRequest::PinCode, AgentRequest::Passkey] {
            assert_eq!(decide(&req, &p(A), None, false), Decision::Reject);
        }
    }

    #[test]
    fn unsolicited_display_ignored() {
        for req in &requests()[3..] {
            assert_eq!(decide(req, &p(A), None, false), Decision::Ignore);
        }
    }

    #[test]
    fn pending_other_device_is_unsolicited() {
        assert_eq!(
            decide(
                &AgentRequest::Confirmation { passkey: 1 },
                &p(B),
                Some(&p(A)),
                false
            ),
            Decision::Ask
        );
        assert_eq!(
            decide(&AgentRequest::PinCode, &p(B), Some(&p(A)), false),
            Decision::Reject
        );
    }

    #[test]
    fn service_trusted_accepts_else_asks() {
        let req = AgentRequest::AuthorizeService {
            uuid: "0000110b".into(),
        };
        for pending in [None, Some(p(A))] {
            assert_eq!(
                decide(&req, &p(A), pending.as_ref(), true),
                Decision::Accept
            );
            assert_eq!(decide(&req, &p(A), pending.as_ref(), false), Decision::Ask);
        }
    }

    #[test]
    fn needs_reply_is_first_three() {
        assert!(PromptKind::Confirm { passkey: 1 }.needs_reply());
        assert!(PromptKind::EnterPin.needs_reply());
        assert!(PromptKind::EnterPasskey.needs_reply());
        assert!(!PromptKind::DisplayPin { pin: "1".into() }.needs_reply());
    }

    #[test]
    fn answer_after_receiver_dropped_is_harmless() {
        let (tx, rx) = smol::channel::bounded(1);
        drop(rx);
        let prompt = Prompt::new(
            OwnedObjectPath::try_from(A).unwrap(),
            PromptKind::EnterPin,
            Some(tx),
        );
        prompt.answer(PromptReply::Cancel);
    }

    #[test]
    fn answer_reaches_receiver() {
        let (tx, rx) = smol::channel::bounded(1);
        let prompt = Prompt::new(
            OwnedObjectPath::try_from(A).unwrap(),
            PromptKind::EnterPin,
            Some(tx),
        );
        prompt.answer(PromptReply::Pin("1234".into()));
        assert_eq!(rx.try_recv().unwrap(), PromptReply::Pin("1234".into()));
    }

    #[test]
    fn ask_body_spanish() {
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            assert_eq!(
                ask_body(&AgentRequest::Confirmation { passkey: 42 }, "Buds"),
                "Buds quiere emparejarse. Clave 000042"
            );
            assert_eq!(
                ask_body(&AgentRequest::Authorization, "Buds"),
                "Buds quiere conectarse"
            );
        });
    }

    #[test]
    fn ask_body_pads_passkey() {
        let body = ask_body(&AgentRequest::Confirmation { passkey: 42 }, "Buds");
        assert_eq!(body, "Buds wants to pair. Passkey 000042");
        assert_eq!(
            ask_body(&AgentRequest::Authorization, "Buds"),
            "Buds wants to connect"
        );
        assert_eq!(
            ask_body(&AgentRequest::AuthorizeService { uuid: "x".into() }, "Buds"),
            "Buds wants to use a service"
        );
    }
}
