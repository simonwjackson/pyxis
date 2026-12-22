# README fixtures: made-up albums, artists and tracks for the README screenshots.
# docs/readme/tools/render.sh applies this to a copy of clients/player/ui/ before it
# renders, so the shipped fixtures keep their own data. Longer names come first.

# Artists
s/Algernon Cadwallader/Cassowary Club/g
s/Death Cab for Cutie/The Harbor Office/g
s/The Smashing Pumpkins/The Marigold Machine/g
s/The Postal Service/The Night Post/g
s/The Get Up Kids/The Early Risers/g
s/System of a Down/Iron Lung Choir/g
s/Minus the Bear/Second Cartographer/g
s/Animals as Leaders/Fractal Herd/g
s/Imogen Heap/Ada Lune/g
s/Hayley Williams/June Okafor/g
s/Hail the Sun/Meridian Youth/g
s/Squarepusher/Circuit Moth/g
s/Aphex Twin/Lumen Field/g
s/Deafheaven/Vessel Bloom/g
s/\bTycho\b/Solstice Radio/g
s/Lifeformed/Kitefall/g
s/blink-182/Backyard Comets/g
s/Glassjaw/Ironwood/g
s/Daughters/Fathoms/g
s/Deftones/Glasshouse Choir/g
s/Cap'n Jazz/Hollis \& the Weather/g
s/Their \/ They're \/ Their/Ferris Wheel Fire/g
s/\bCursive\b/Lowercase/g
s/\bOwen\b/Hollis/g

# Albums (American Football is both an artist and its albums)
s/Some Kind of Cadwallader/Some Kind of Weather/g
s/Mellon Collie and the Infinite Sadness/Every Bright Disaster/g
s/Mellon_Collie_and_the_Infinite_Sadness/Every_Bright_Disaster/g
s/Where Have All the Merrymakers Gone\?/Who Turned the Lights Down?/g
s/Something to Write Home About/Postcards from Nowhere/g
s/You Won't Get What You Want/Nothing Arrives on Time/g
s/Selected Ambient Works 85–92/Tape Studies 1–12/g
s/American Football/Little Kestrel/g
s/american football/little kestrel/g
s/Transatlanticism/Ferry Lights/g
s/Speak for Yourself/Say It Plainly/g
s/Material Control/Hard Weather/g
s/Siamese Dream/Copper Summer/g
s/Planet of Ice/Glacier Hours/g
s/Menos el Oso/Tide Tables/g
s/Around the Fur/Under the Coat/g
s/Diamond Eyes/Saltwater Eyes/g
s/White Pony/Grey Lantern/g
s/Parrot Flies/Bright Gutters/g
s/New Leaves/Paper Lanterns/g
s/Dude Ranch/Skate Shop Summer/g
s/Big Loada/Fast Hands/g
s/\bDomestica\b/Housewarming/g
s/\bSunbather\b/Halcyon Rooms/g
s/\bFastfall\b/Updraft/g
s/\bToxicity\b/Static Fever/g
s/\bEllipse\b/Orbitals/g
s/\bGive Up\b/Return Address/g
s/\bAwake\b/Wakeful/g
s/\bPlans\b/Blueprints/g
s/\bGore\b/Velvet Static/g
s/\bDive\b/Drift/g

# Tracks that show in the rendered screens: Halcyon Rooms, Now playing, Devices,
# Bookmarks and Search.
s/The District Sleeps Alone Tonight/The City Keeps Its Lights On/g
s/Such Great Heights/Small Hours, Large Rooms/g
s/The Sound of Settling/The Sound of Moving In/g
s/Uncomfortably Numb/Slow to Answer/g
s/My Instincts Are the Enemy/My Better Judgement/g
s/Live at Webster Hall/Live at the Grange/g
s/The Summer Ends/The Season Turns/g
s/Never Meant/Never Said/g
s/Dream House/Summer Kitchen/g
s/\bIrresistible\b/Halfway Lit/g
s/Please Remember/Say It Back/g
s/\bVertigo\b/Undertow/g
s/"Windows"/"Shutters"/g
s/The Pecan Tree/The Walnut Grove/g
s/"1979"/"Nineteen Summers"/g

# Stress-case names (long titles), so no real person's name is left in the data.
s/Donovan Melero/Rory Vance/g
s/Dawn_to_Dusk/Morning_Side/g

# The released player shows a track as on the core, from a plugin or unavailable.
# Tracks held by another device are a fixture-only state, so show them as plugin tracks.
s/avail: Avail\.device, where: "unzen"/avail: Avail.fetch, where: "YouTube Music"/g

# Labels as the released player writes them (clients/player/src/adapters.rs):
# a local file is its format and bitrate, a track to fetch has no label,
# a listen note is the last track heard, and "added" is the ISO date.
s/"FLAC 24\/96"/"FLAC 2450 kbps"/g
s/"FLAC 24\/48"/"FLAC 1430 kbps"/g
s/"FLAC 24\/44\.1"/"FLAC 1320 kbps"/g
s/"FLAC 16\/44\.1"/"FLAC 880 kbps"/g
s/"MP3 320"/"MP3 320 kbps"/g
s/(avail: Avail\.fetch, where: )"[^"]*"/\1""/g
s/(self\.all\[0\], day: "Today", note: )"[^"]*"/\1"Halfway Lit"/
s/(self\.all\[19\], day: "Today", note: )"[^"]*"/\1"Small Hours, Large Rooms"/
s/(self\.all\[1\], day: "Yesterday", note: )"[^"]*"/\1"The Sound of Moving In"/
s/(self\.all\[17\], day: "Yesterday", note: )"[^"]*"/\1"Low Tide Hours"/
s/(self\.all\[12\], day: "Yesterday", note: )"[^"]*"/\1"Slack Water"/
s/(self\.all\[2\], day: "Thu", note: )"[^"]*"/\1"The Season Turns"/
s/(self\.all\[6\], day: "Thu", note: )"[^"]*"/\1"Pale Signal"/
s/(self\.all\[9\], day: "Wed", note: )"[^"]*"/\1"Northbound"/
s/added: "Jan ([0-9]{4})"/added: "\1-01-14"/g
s/added: "Feb ([0-9]{4})"/added: "\1-02-09"/g
s/added: "Mar ([0-9]{4})"/added: "\1-03-21"/g
s/added: "Apr ([0-9]{4})"/added: "\1-04-03"/g
s/added: "May ([0-9]{4})"/added: "\1-05-17"/g
s/added: "Jun ([0-9]{4})"/added: "\1-06-28"/g
s/added: "Jul ([0-9]{4})"/added: "\1-07-11"/g
s/added: "Aug ([0-9]{4})"/added: "\1-08-02"/g
s/added: "Sep ([0-9]{4})"/added: "\1-09-19"/g
s/added: "Oct ([0-9]{4})"/added: "\1-10-06"/g
s/added: "Nov ([0-9]{4})"/added: "\1-11-24"/g
s/added: "Dec ([0-9]{4})"/added: "\1-12-12"/g
