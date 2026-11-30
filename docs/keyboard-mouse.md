# Keyboard and mouse

The title knows game pads only. With `VICTORY_KBM=1` (in the launcher: Controls, on by
default) the keyboard and the mouse are that pad. A connected controller works as before.
The old name `VICTORY_KBM_PC=1` turns the same thing on when `VICTORY_KBM` is not set.
With `VICTORY_KBM=0` the plain stand-in keys of `README-fxceless.md` are in use.

## The mouse

Click into the window and it holds the mouse: the cursor is hidden and moving turns the
view. That click does nothing else. `F2` does the same. `Esc`, whatever key, button or wheel means Menu, `Alt+Tab`, the Windows key,
`F2` again or any other window in front frees it at once. Mouse buttons and the wheel reach the title only while the mouse is held.

## Keys

| Key | On foot | Vehicle |
|---|---|---|
| W S | move | accelerate (RT), brake and reverse (LT) |
| A D | move | steer |
| Shift | run (X) | boost (A) |
| Space | jump (A) | handbrake (RB) |
| Ctrl | crouch (L3) | horn (L3) |
| H | special (R3) | horn (L3) |
| Q | cover (RB; a tab while the weapon wheel is open) | D-pad left |
| E | interact (D-pad right) | D-pad right |
| left mouse | fire (RT) | |
| right mouse | aim (LT) | |
| wheel | (phone and map) | D-pad right and left |
| middle mouse | look behind, special (R3) | the same |
| Tab | weapon wheel, hold (LB) | the same |
| F | enter, mount (Y) | leave (Y) |
| R, X | reload (B), X | the same |
| G, Z | throw (D-pad left), radar (D-pad down) | the same |
| P | phone out (D-pad up), and away (B) at the next press; the wheel scrolls in it | the same |
| 1 2 3 4 | D-pad up, down, left, right | the same |
| C | look behind (R3) | the same |
| I J K L | right stick | the same |
| Num 8, Num 5 | | left stick up and down |
| M | map (View), and away (B) at the next press: the mouse moves it (left stick), the wheel zooms (RT, LT), left click is A, right click leaves | the same |
| Esc | pause (Menu) | the same |
| F1 | the settings menu; the title does not see it | the same |
| Enter, Backspace, arrows | A, B, D-pad (menus) | the same |

What a pad button does is the title's choice. The lines above follow common third-person
pad layouts; the vehicle's LB and D-pad lines are the least certain. If one is wrong, change
it in the key file.

## Which layout is in use

The title does not say whether the player drives. Letting go of `F` changes the layout,
and `Caps Lock` changes it by hand when that was wrong (no vehicle near, a cutscene that
puts the player into one). `F` pressed while the mouse is free (a menu) changes no layout,
unless the mouse was never held since the start. At each change the layout's name is shown
for 4 s in the lower right corner (not with `VICTORY_KEY_GUIDE=0`). `Caps Lock` does nothing else then. The log says `key layout`
at each change; in diagnostics builds the on-screen panel (F3) shows it on its last line.

## The settings menu

`F1` opens a menu in the lower right corner: the mouse's sensitivity, up and down, while aiming
and invert (left and right), and every button's keys. Up and down or the wheel choose, `Enter` or
a click changes: press the new key, `Esc` for no change. `Caps Lock` shows the other layout. `F1`
or `Esc` closes it. The title sees no keys and no mouse meanwhile (a controller plays on). Keys go
into the key file (the one before stays as `keys.txt.old`), the mouse into `mouse.txt`. The
movement keys (W A S D) are changed in the key file alone.

The name of the layout is shown for 4 s at each change (not with `VICTORY_KEY_GUIDE=0`); `always`
shows the keys in use until the menu is closed. Without `VICTORY_KBM=1` there is no menu and `F1`
is the title's.

## The sensitivity while playing

`Page Up` and `Page Down` slide the mouse's sensitivity (10 to 500 %, on top of the launcher's);
the slider is shown for 4 s and the value kept in `mouse.txt` beside the key file. A key file
that binds these keys has them instead.

## The key file

`keys.txt` in the store folder (beside `victory-data`), or `VICTORY_KBM_FILE`. Only what
differs from the defaults has to be in it:

    foot.Space = X
    vehicle.MouseLeft = RB
    all.0xBC = Left

`VICTORY_KBM_WRITE=1` writes all defaults with an explanation, if there is no file yet.
Lines that say nothing known are named once in the log (the first 20) and ignored; a file
larger than 64 KB is not read. The file is looked at once a second: changes count while
the title runs, without a restart. One that cannot be read (held by an editor) is tried
again each second; the keys stay as they were until then.

## Tuning

| Variable | Default | What it does |
|---|---|---|
| `VICTORY_MOUSE_SENS` | 1.0 | How far the view turns |
| `VICTORY_MOUSE_SENS_Y` | 1.0 | Up and down, on top |
| `VICTORY_MOUSE_AIM` | 1.0 | While aiming, on top |
| `VICTORY_MOUSE_INVERT_Y` | 0 | `1`: mouse up looks down |
| `VICTORY_MOUSE_DPI` | 800 | The mouse's own DPI: the same hand movement turns the same |
| `VICTORY_MOUSE_FULL_SPEED` | 2200 | Counts a second that push the stick all the way (at 800 DPI: 7 cm a second) |
| `VICTORY_MOUSE_DEADZONE` | 0.24 | The stick's shortest push. Raise it if small movements do nothing, lower it if they jump |
| `VICTORY_MOUSE_SETTLE_MS` | 67 | Only for a title that does not look at the pad once a frame (one that does is told at each look what the mouse moved since the last): how long a movement is spread over: two frames at 30 a second. Shorter than a frame loses small movements |
| `VICTORY_MOUSE_QUEUE_MS` | 67 | How long the view may turn on after a movement faster than the stick goes |
| `VICTORY_MOUSE_RAW` | auto | `1`: raw input only, `0`: the cursor put back to the middle, else found out: raw input whenever it comes, the cursor when it moved for 0.3 s and no raw event came |

The title turns the view at a speed, not by an angle, and no faster than its own stick
speed. Of movement faster than that, 67 ms are turned late and the rest is dropped, so that
the view stops with the hand. Raise the title's own camera speed and lower the sensitivity
here if fast turns come out too short; raise the sensitivity if every turn does.
