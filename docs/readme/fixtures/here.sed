# README clip, the state before the tap: the phone plays its own music.
# The released player sets these in clients/player/src/bridge/player.rs (show):
# host "This device", host_is_this true, icon "phone" when no session is controlled.
# state.slint's defaults are the after state (controlling Living Room), so only the
# before render needs this edit.
s/in-out property <string> host: "Living Room";/in-out property <string> host: "This device";/
s/in-out property <string> host-icon: "speaker";/in-out property <string> host-icon: "phone";/
s/in-out property <bool> host-is-this: false;/in-out property <bool> host-is-this: true;/
