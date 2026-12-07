# Custom Scenario+

Adds two choices to the single-player **Custom Scenario** screen:

- **Race > Map Default**: you play the race the map gives your start location. The game's map
  setup has this built in; the list only lacked the choice.
- **Tileset > Random**: at Start the plugin picks Forest, Winter, Wasteland or Swamp. The game's
  list has no Random of its own.

Race and Resources already have Random in the game; it is decided at Start, and so is the tileset
here. Restart Scenario replays the same map with the same race, resources and tileset (the restart
itself is not this plugin's job).

Campaigns and multiplayer games are left as they are.

## Card

The plugin's card in the plugin manager (the gear next to "N plugins loaded" on the title
screen):

- **Debug Log** (on until you switch it off): the plugin's debug lines go to its own folder,
  `w2r\logs\w2r-custom-scenario-plus\`, not to `w2r.log`: one file per game launch, named by its
  start time (the last 50 launches or 14 days are kept, whichever keeps more), and one per match
  (`match_...`), kept until you clean them up. A file that reaches about 10 MB goes on in
  `..._2.log`. Off: nothing is written. On: `w2r.log` gets one line saying where the file is.
- **Clean up match logs**: deletes the match logs after asking.

## How it works

- `TransitionGameState`: when the Custom Scenario screen opens (state 20), `SpRaceOptions` gets a
  copy with the game's own Map Default key (from `SpOpponentsOptions`) added at the end, and
  `SpTilesetOptions` a copy with the game's Random key (from the race list) added at the end. The
  game's choices keep their places, which Start reads.
- At Start (state 20 to 5, single player): if `SpRaceCurrent` is Map Default, the race in
  `PendingGameSetup` becomes 2, the value the map setup leaves as the map has it; if
  `SpTilesetCurrent` is Random, one of the four tilesets is written into the option bits in
  `PendingGameSetup` (the game wrote none for a choice past its own).
- When the screen is left, at shutdown and at unload the game's lists are put back.

## Capabilities

- `game.read`: look up the symbols it uses (`TransitionGameState`, `GameStateCurrent`,
  `NetworkedMatch`, `PendingGameSetup`, `SpRaceOptions`, `SpRaceCurrent`, `SpOpponentsOptions`,
  `SpTilesetOptions`, `SpTilesetCurrent`, and, for the debug log only, `SpResourcesCurrent`).
- `hooks.raw`: the detour above, which always calls the original function, and the symbols'
  addresses to read the screen's choices, swap its lists and write the race and tileset.

It acts only in single player, so `affects_simulation` is false.

Game build 1.0.2.2818.

## Licence

MIT; see [LICENSE](LICENSE).
