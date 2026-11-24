//! Unsolicited events: frames with status 0x7F and a one-byte token.
//!
//! Tokens 1 and 2 come on the stream id 0x06 and delimit a measurement stream. Tokens 3
//! to 6 come on the event id 0xFF and can arrive at any time: before, between or after
//! the frames of a reply or a stream. Events are never acknowledged.

use super::frame::{EVENT_ID, STREAM_ID};

/// The token of an event frame (its one payload byte).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Token {
    /// 1, on the stream id: data frames follow.
    StreamStart,
    /// 2, on the stream id: the stream has ended.
    StreamEnd,
    /// 3, on the event id: the front-panel button was pressed.
    ButtonPressed,
    /// 4, on the event id: the button was held. The firmware has ejected the sheet,
    /// switched the lamp off, put the head back and set the LED idle.
    ButtonHeld,
    /// 5, on the event id: the lamp went off (also after `LP 00` and during the
    /// lamp-off dark reading). The meaning is inferred.
    LampOff,
    /// 6, on the event id: sent after every reply (error replies included) and after a
    /// stream's end token. Meaning unknown; ignored.
    AfterReply,
    /// Any other token; not seen on the unit.
    Other(u8),
}

impl Token {
    /// The token of a byte.
    #[must_use]
    pub const fn from_byte(byte: u8) -> Self {
        match byte {
            1 => Self::StreamStart,
            2 => Self::StreamEnd,
            3 => Self::ButtonPressed,
            4 => Self::ButtonHeld,
            5 => Self::LampOff,
            6 => Self::AfterReply,
            other => Self::Other(other),
        }
    }

    /// The token byte.
    #[must_use]
    pub const fn byte(self) -> u8 {
        match self {
            Self::StreamStart => 1,
            Self::StreamEnd => 2,
            Self::ButtonPressed => 3,
            Self::ButtonHeld => 4,
            Self::LampOff => 5,
            Self::AfterReply => 6,
            Self::Other(byte) => byte,
        }
    }

    /// The token of an event frame's payload: its first byte, `None` if it is empty.
    #[must_use]
    pub fn from_payload(payload: &[u8]) -> Option<Self> {
        payload.first().map(|&byte| Self::from_byte(byte))
    }
}

/// An event the driver acts on: tokens 3, 4 and 5 on the event id 0xFF. The same tokens
/// on another id, token 6 and the stream tokens change nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Event {
    /// The button was pressed: a request to abort the page at the next safe point.
    ButtonPressed,
    /// The button was held: the page is cancelled, and the firmware has ejected the
    /// sheet, switched the lamp off, put the head back and set the LED idle. Commands
    /// are answered with status 0x14 for about 3 s.
    ButtonHeld,
    /// The lamp went off.
    LampOff,
}

impl Event {
    /// The event an event frame carries, if it is one the driver acts on.
    #[must_use]
    pub fn from_frame(reply_id: u8, token: Option<Token>) -> Option<Self> {
        if reply_id != EVENT_ID {
            return None;
        }
        match token? {
            Token::ButtonPressed => Some(Self::ButtonPressed),
            Token::ButtonHeld => Some(Self::ButtonHeld),
            Token::LampOff => Some(Self::LampOff),
            Token::StreamStart | Token::StreamEnd | Token::AfterReply | Token::Other(_) => None,
        }
    }
}

/// Whether an event frame on the stream id carries a stream token: the start or end of
/// the stream.
#[must_use]
pub fn stream_token(reply_id: u8, token: Option<Token>) -> Option<Token> {
    match token {
        Some(token @ (Token::StreamStart | Token::StreamEnd)) if reply_id == STREAM_ID => {
            Some(token)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_round_trip() {
        for byte in 0..=u8::MAX {
            assert_eq!(Token::from_byte(byte).byte(), byte);
        }
        assert_eq!(Token::from_payload(&[]), None);
        assert_eq!(Token::from_payload(&[4, 9]), Some(Token::ButtonHeld));
    }

    #[test]
    fn only_tokens_3_to_5_on_the_event_id_are_acted_on() {
        assert_eq!(Event::from_frame(0xFF, Some(Token::ButtonPressed)), Some(Event::ButtonPressed));
        assert_eq!(Event::from_frame(0xFF, Some(Token::ButtonHeld)), Some(Event::ButtonHeld));
        assert_eq!(Event::from_frame(0xFF, Some(Token::LampOff)), Some(Event::LampOff));
        assert_eq!(Event::from_frame(0xFF, Some(Token::AfterReply)), None);
        assert_eq!(Event::from_frame(0xFF, None), None);
        assert_eq!(Event::from_frame(0x06, Some(Token::ButtonHeld)), None);
        assert_eq!(Event::from_frame(0x02, Some(Token::ButtonPressed)), None);
        assert_eq!(stream_token(0x06, Some(Token::StreamStart)), Some(Token::StreamStart));
        assert_eq!(stream_token(0xFF, Some(Token::StreamStart)), None);
    }
}
