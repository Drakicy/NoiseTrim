/// An endpoint on a software audio adapter. Adapter IDs are valid for one PnP snapshot.
pub(super) struct Endpoint {
    pub id: String,
    pub adapter: u32,
    pub recording: bool,
    pub active: bool,
}

pub(super) fn find<'a>(endpoints: &'a [Endpoint], output: &str, input: &str) -> Option<&'a str> {
    let playback = endpoints
        .iter()
        .find(|e| !e.recording && e.active && e.id.eq_ignore_ascii_case(output))?;
    let mut peers = endpoints.iter().filter(|e| e.adapter == playback.adapter);
    // Inactive endpoints also count. Otherwise disabling one side of two cables can
    // make an unrelated recording endpoint appear to be the selected output's pair.
    let first = peers.next()?;
    let second = peers.next()?;
    if peers.next().is_some() || first.recording == second.recording {
        return None;
    }
    let recording = if first.recording { first } else { second };
    (recording.active && !recording.id.eq_ignore_ascii_case(input)).then_some(&recording.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint(id: &str, adapter: u32, recording: bool) -> Endpoint {
        Endpoint {
            id: id.into(),
            adapter,
            recording,
            active: true,
        }
    }

    #[test]
    fn matches_only_the_selected_software_adapters_recording_endpoint() {
        let devices = [
            endpoint("record-other", 3, true),
            endpoint("record-route", 7, true),
            endpoint("playback-route", 7, false),
            endpoint("playback-other", 3, false),
        ];
        assert_eq!(
            find(&devices, "Playback-Route", "physical-mic"),
            Some("record-route")
        );
        assert_eq!(
            find(&devices, "playback-other", "physical-mic"),
            Some("record-other")
        );
        assert_eq!(find(&devices, "playback-route", "Record-Route"), None);
        assert_eq!(find(&devices, "speakers", "physical-mic"), None);
    }

    #[test]
    fn rejects_inactive_or_ambiguous_pairs() {
        let mut devices = vec![
            endpoint("playback", 7, false),
            endpoint("recording", 7, true),
        ];
        devices[1].active = false;
        assert_eq!(find(&devices, "playback", "mic"), None);
        devices[1].active = true;
        let mut other = endpoint("playback-disabled", 7, false);
        other.active = false;
        devices.push(other);
        assert_eq!(find(&devices, "playback", "mic"), None);
        devices.push(endpoint("recording-other", 7, true));
        assert_eq!(find(&devices, "playback", "mic"), None);
    }
}
