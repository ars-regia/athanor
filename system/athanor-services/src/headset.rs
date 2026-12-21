//! The combo jack's question (doc_session_daemons.md SD15, doc_osd.md OD19): which card asks
//! what was plugged in, and what each answer selects. A combo jack is a group of ports whose
//! availability the server can only report together (libpulse's availability group): it knows
//! something was plugged in, not whether it has a microphone. Such a group holds both a
//! headset microphone and a headphone microphone. No libpulse type: the audio model reads the
//! ports into [`Card::ports`] and carries out the [`Plan`].

use crate::audio::{Card, Port, PortKind};

/// What the person says they plugged in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// Headphones without a microphone: the card's own microphone stays the input.
    Headphones,
    /// A headset: its microphone becomes the input.
    Headset,
}

/// What the audio model does for a choice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    /// Selects each port on the device that carries it: `(device, port)` of an output and of an
    /// input; `None` leaves that side as it is.
    Ports {
        /// The output's device and port.
        output: Option<(String, String)>,
        /// The input's device and port.
        input: Option<(String, String)>,
    },
    /// Switches the card to this profile first, since the active one carries not every port
    /// the choice needs; the ports follow once the server reports the profile active.
    Profile(String),
}

/// The availability group of `card`'s combo jack while something is plugged into it: a group
/// with an available headset microphone and an available headphone microphone.
pub fn combo(card: &Card) -> Option<&str> {
    let offered = |port: &Port, kind: PortKind| port.input && port.kind == kind && port.available;
    card.ports.iter().find_map(|headset| {
        let group = headset.group.as_deref()?;
        (offered(headset, PortKind::Headset)
            && card
                .ports
                .iter()
                .any(|mic| mic.group.as_deref() == Some(group) && offered(mic, PortKind::Mic)))
        .then_some(group)
    })
}

/// The ports `choice` selects on `card`, where `carrier(input, port)` names the device that
/// carries a port; else why the choice cannot be carried out.
///
/// - Headset: the combo jack's headset microphone, and its headphones output when it has one.
/// - Headphones: the combo jack's headphones output, and the card's own microphone, an
///   available microphone outside the jack's group, when it has one.
///
/// A port the active profile does not carry needs the profile first: the highest-priority one
/// the card offers that carries every port the choice needs.
pub fn plan(
    card: &Card,
    choice: Choice,
    carrier: impl Fn(bool, &str) -> Option<String>,
) -> Result<Plan, &'static str> {
    let group = combo(card).ok_or("the card has no combo jack with something plugged in")?;
    let in_group = |port: &&Port| port.group.as_deref() == Some(group);
    let output = card
        .ports
        .iter()
        .filter(in_group)
        .find(|port| !port.input && port.kind == PortKind::Headphones && port.available);
    let input = match choice {
        Choice::Headset => card
            .ports
            .iter()
            .filter(in_group)
            .find(|port| port.input && port.kind == PortKind::Headset),
        Choice::Headphones => card.ports.iter().find(|port| {
            port.input
                && port.kind == PortKind::Mic
                && port.available
                && port.group.as_deref() != Some(group)
        }),
    };
    let needed: Vec<&Port> = output.into_iter().chain(input).collect();
    let Some(first) = needed.first() else {
        return Err("the card has no port for the choice");
    };
    let carried = |port: &Port| {
        card.active
            .as_deref()
            .is_some_and(|active| port.profiles.iter().any(|p| p == active))
    };
    if needed.iter().all(|port| carried(port)) {
        let on = |port: Option<&Port>| -> Result<Option<(String, String)>, &'static str> {
            port.map(|port| {
                carrier(port.input, &port.name)
                    .map(|device| (device, port.name.clone()))
                    .ok_or("no device of the card carries the port")
            })
            .transpose()
        };
        return Ok(Plan::Ports {
            output: on(output)?,
            input: on(input)?,
        });
    }
    // Each port lists its profiles from the highest priority down.
    first
        .profiles
        .iter()
        .find(|profile| {
            needed.iter().all(|port| port.profiles.contains(profile))
                && card
                    .profiles
                    .iter()
                    .any(|offered| &offered.name == *profile)
        })
        .map(|profile| Plan::Profile(profile.clone()))
        .ok_or("no profile of the card carries the ports of the choice")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::audio::Profile;

    pub(crate) const DUPLEX: &str = "output:analog-stereo+input:analog-stereo";
    const JACK: &str = "Headphone Mic";

    fn port(name: &str, input: bool, kind: PortKind, group: Option<&str>) -> Port {
        Port {
            name: name.into(),
            input,
            kind,
            available: true,
            group: group.map(str::to_owned),
            profiles: vec![DUPLEX.into(), "output:analog-stereo".into()],
        }
    }

    /// A laptop's analog card with a combo jack, as ACP lists it, the jack plugged in.
    pub(crate) fn laptop() -> Card {
        Card {
            index: 3,
            name: "alsa_card.pci-0000_00_1f.3".into(),
            label: "Built-in Audio".into(),
            profiles: vec![
                Profile {
                    name: DUPLEX.into(),
                    label: "Analog Stereo Duplex".into(),
                },
                Profile {
                    name: "output:analog-stereo".into(),
                    label: "Analog Stereo Output".into(),
                },
            ],
            active: Some(DUPLEX.into()),
            ports: vec![
                port("analog-output-speaker", false, PortKind::Other, None),
                port(
                    "analog-output-headphones",
                    false,
                    PortKind::Headphones,
                    Some(JACK),
                ),
                port("analog-input-internal-mic", true, PortKind::Mic, None),
                port(
                    "analog-input-headset-mic",
                    true,
                    PortKind::Headset,
                    Some(JACK),
                ),
                port(
                    "analog-input-headphone-mic",
                    true,
                    PortKind::Mic,
                    Some(JACK),
                ),
            ],
        }
    }

    fn carrier(input: bool, _: &str) -> Option<String> {
        Some(if input { "source" } else { "sink" }.into())
    }

    fn ports(output: &str, input: &str) -> Plan {
        Plan::Ports {
            output: Some(("sink".into(), output.into())),
            input: Some(("source".into(), input.into())),
        }
    }

    #[test]
    fn a_plugged_combo_jack_asks_and_an_empty_one_does_not() {
        let mut card = laptop();
        assert_eq!(combo(&card), Some(JACK));
        for port in card.ports.iter_mut().filter(|p| p.group.is_some()) {
            port.available = false;
        }
        assert_eq!(combo(&card), None, "nothing plugged in");
    }

    #[test]
    fn a_jack_without_both_microphones_does_not_ask() {
        let mut card = laptop();
        card.ports
            .retain(|port| port.name != "analog-input-headphone-mic");
        assert_eq!(combo(&card), None, "a headset jack alone");
        let mut card = laptop();
        for port in &mut card.ports {
            port.group = None;
        }
        assert_eq!(combo(&card), None, "ports the server tells apart");
    }

    #[test]
    fn the_headset_choice_selects_the_headset_microphone_and_the_headphones() {
        assert_eq!(
            plan(&laptop(), Choice::Headset, carrier),
            Ok(ports(
                "analog-output-headphones",
                "analog-input-headset-mic"
            ))
        );
    }

    #[test]
    fn the_headphones_choice_keeps_the_cards_own_microphone() {
        assert_eq!(
            plan(&laptop(), Choice::Headphones, carrier),
            Ok(ports(
                "analog-output-headphones",
                "analog-input-internal-mic"
            ))
        );
        let mut card = laptop();
        card.ports
            .retain(|port| port.name != "analog-input-internal-mic");
        assert_eq!(
            plan(&card, Choice::Headphones, carrier),
            Ok(Plan::Ports {
                output: Some(("sink".into(), "analog-output-headphones".into())),
                input: None,
            }),
            "no microphone of its own: the input is left as it is"
        );
    }

    #[test]
    fn a_port_outside_the_active_profile_switches_the_profile_first() {
        let mut card = laptop();
        card.active = Some("output:analog-stereo".into());
        for port in card.ports.iter_mut().filter(|p| p.input) {
            port.profiles = vec![DUPLEX.into()];
        }
        assert_eq!(
            plan(&card, Choice::Headset, carrier),
            Ok(Plan::Profile(DUPLEX.into()))
        );
        card.profiles.retain(|profile| profile.name != DUPLEX);
        assert!(
            plan(&card, Choice::Headset, carrier).is_err(),
            "a profile the card does not offer is never asked for"
        );
    }

    #[test]
    fn a_choice_with_nothing_to_select_or_no_device_is_refused() {
        let mut card = laptop();
        card.ports.retain(|port| port.group.is_none());
        assert!(plan(&card, Choice::Headset, carrier).is_err());
        assert!(plan(&laptop(), Choice::Headset, |_, _| None).is_err());
    }
}
