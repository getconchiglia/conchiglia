# User guide

- [Opening a library](#opening-a-library)
- [Main window](#main-window)
- [DS and GBA libraries](#ds-and-gba-libraries)
- [Keyboard shortcuts](#keyboard-shortcuts)
- [Game controllers](#game-controllers)
- [Covers](#covers)
- [Renaming files](#renaming-files)
- [Lost saves](#lost-saves)
- [Duplicates](#duplicates)
- [Save slots](#save-slots)
- [Save synchronization](#save-synchronization)
- [Play time and last played](#play-time-and-last-played)
- [File check](#file-check)
- [Updates](#updates)
- [Data and privacy](#data-and-privacy)

## Opening a library

Open a folder with the round button at the top or from the menu, or drop it on the window. Conchiglia lists the `.nds`
or `.gba` files that it contains, including those in subfolders. Each file is read once.
Afterwards, only new and modified files are read.

If the folder belongs to a cloud drive, files that are not available locally are downloaded
when they are first read.

Applications without a game code, such as homebrew, are hidden by default. They can be shown
from the View menu or the settings.

Conchiglia also accepts command-line arguments:

```sh
conchiglia                # opens the last folder
conchiglia some/folder    # opens a folder in the current library
conchiglia game.nds       # opens the folder of a game and shows its details
conchiglia --debug        # enables logging
```

When a game starts, the emulator receives the focus, and controller input is ignored until
Conchiglia returns to the foreground.

## Main window

The round buttons above the games provide the main functions. Point at one to see its name and
its shortcut:

| Button | Action |
| --- | --- |
| Consoles | Show the DS or GBA library. The current one is filled with its color |
| Clock, bars or lines | Change the sort order. The symbol represents the order that will be applied |
| Cloud | Synchronize the saves, or connect to a server if none is configured. It is red if the last synchronization failed |
| Disk | Show or hide the saves and the details of the selected game |
| Pencil | Rename files, assign lost saves and remove duplicates |
| Folder | Open a folder |
| Gear | Settings |
| Arrow | [Update](#updates) and restart. Displayed only when a new version is ready |

The title of the selected game, its publisher, the last session and the state of its save are
displayed above the grid. The line below the grid shows the current folder, the available
actions, which can also be clicked, and the position of the selected game.

Click a game to select it, double-click it to start it, or use the secondary mouse button to show
its details.

## DS and GBA libraries

The first two round buttons select the library. Each library has its own folder, list of recent
folders and emulator. If both libraries use the same folder, each one only shows its own games.

Conchiglia detects melonDS and DeSmuME for DS games, and mGBA and VisualBoyAdvance-M for GBA
games. Any other emulator that accepts a game file as an argument can be selected in the
settings.

GBA files contain a game code and a short name, but no full title or icon. The GBA library
therefore differs from the DS library in the following ways:

- Games are identified by their file name. They can be renamed individually in the details
  panel, but not from a template.
- Covers are not downloaded. Local images can be used instead.
- Duplicates are not preselected, because modified games often have the same code and size as
  the original.
- The entire file is read the first time that the saves of a game are needed, in order to
  distinguish modified games from the original. This happens in the background, and a progress
  bar is displayed.
- If a GBA game and a DS game in the same folder have the same file name, save slots and
  synchronization are disabled for the GBA game until one of them is renamed.

## Keyboard shortcuts

| Key | Action |
| --- | --- |
| Arrow keys | Move the selection |
| Enter | Start the selected game |
| Space, Ctrl/Cmd + I | Show or hide details |
| Ctrl/Cmd + D | Open the DS library |
| Ctrl/Cmd + G | Open the GBA library |
| 1, 2, 3 | Sort by title, last played or most played |
| Ctrl/Cmd + F | Search |
| Ctrl/Cmd + O | Open a folder |
| Ctrl/Cmd + R, F5 | Refresh |
| Ctrl/Cmd + T | Tidy up file names |
| Ctrl/Cmd + , | Settings |

All actions are also available from the menu bar.

## Game controllers

On-screen hints show the function of each button, with the symbols of the connected controller.
In the following table, the four main buttons are identified by their position.

| Button | Action |
| --- | --- |
| D-pad, left stick | Move the selection. Press up from the first row to reach the round buttons |
| Bottom button | Confirm or start the selected game |
| Right button | Back |
| Top button | Show or hide details |
| Left button | Search with the on-screen keyboard |
| Shoulder buttons | Change the sort order, or the tab in a dialog |
| Triggers | Move up or down three rows |
| Start | Move to the round buttons, or back to the games |
| Select | Open the settings |

The bottom and right buttons are swapped on controllers that conventionally confirm with the
right button. This behavior can be changed in the settings. Dialogs provided by the operating
system, such as those for choosing an emulator or an image, require a mouse or a keyboard.

## Covers

Covers for DS games are downloaded from [GameTDB](https://www.gametdb.com). To use a local
image, open the details of a game and drop a PNG or JPEG file on the window. If no cover is
available, the icon stored in the game file is displayed.

Downloads can be disabled in the settings.

## Renaming files

**Tidy up file names** proposes a name for each file, based on a template such as
`{title} ({region}) [{code}]`. No file is changed until the operation is confirmed, and the last
operation can be undone.

Saves (`.sav`, `.dsv`) and numbered save states (such as `.ml1` and `.ss1`) are renamed with
their game. Existing files are never overwritten.

## Lost saves

The **Lost saves** tab lists the saves whose name does not match any game. Conchiglia compares
file names and examines the contents of each save, which often include the title or code of the
game. Unambiguous matches are filled in automatically, and the remaining ones can be assigned
manually.

Assigning a save renames it and moves it next to its game. If the game already has a save, the
existing one is kept with `(previous)` in its name. The operation can be undone. Unneeded saves
can be moved to the trash.

## Duplicates

The **Duplicates** tab lists multiple copies of the same game, and suggests keeping the one with
the most recent save that is not empty. Only copies with the same header and size are
preselected. Different versions and regions must be selected manually.

Removed copies are moved to the trash, together with their saves.

## Save slots

Each game can have up to ten saves. The details panel lists them with the date of the progress
in each one. Select a slot to use it, or use the **New**, **Rename** and **Delete** buttons.

When a game has more than one slot, Conchiglia asks which one to use each time the game starts,
with the last one already selected.

The first slot is the standard save file. Additional slots are stored in a `saves` folder next to
the game, with the extensions `.sav1`, `.sav2` and so on, as in Conchiglia 3DS. When a game starts
from one of these slots, its save temporarily replaces the standard one. Both files are restored
when the emulator closes or, if Conchiglia was closed first, the next time it opens.

This has the following implications:

- The emulator must store saves next to the games, which is the default for melonDS and mGBA.
- Games started without Conchiglia use the first slot.
- Save states are managed by the emulator and are shared by all slots.
- Slots are not available for `.dsv` files.

Deleted slots are kept as `.bak` files.

## Save synchronization

Saves can be shared with other computers, and with consoles that run
[Conchiglia 3DS](https://github.com/getconchiglia/conchiglia-3ds) or
[Conchiglia DSi](https://github.com/getconchiglia/conchiglia-dsi), through a self-hosted
[Conchiglia Cloud](https://github.com/getconchiglia/conchiglia-cloud) server.

### Setup

1. On the web page of the server, add a computer. The page shows a QR code and the same code as
   text.
2. In Conchiglia, select the cloud at the top of the window.
3. Provide the code in one of the following ways:
   - Select **Turn the webcam on** and show it the QR code, for example on the screen of a phone.
     The operating system may ask for permission the first time.
   - If the page is open on the same computer, copy the code and paste it in the text field.
   - Paste or drop a picture of the QR code, or select it with **Choose a picture**.

The connection is established as soon as the code is recognized, and the saves are synchronized.
To use another server or account, select **Connect again** in the settings. Synchronization can be
suspended there without removing the account.

### When saves are synchronized

All saves are synchronized when a folder is opened, after the emulator closes, and when the cloud at
the top of the window is selected. To synchronize a single game, select **Synchronize this game** in
the **Game** menu.

Before a game starts, the local save is compared with the one on the server. If they differ,
Conchiglia shows the date of each, indicates which one would be kept, and offers to synchronize
or to continue with the local save.

### Conflicts

- If only one of the two saves has changed since the last synchronization, that one is kept.
- If both have changed, the most recent is kept, and the other is preserved on the server or as a
  `.sav.bak` file.
- An empty save never replaces another save.
- Slots are shared together with their names. Deleting a slot in Conchiglia also deletes it from
  the other devices, unless one of them contains newer progress. A save file that is deleted
  manually is downloaded again.

If Conchiglia and the server are not compatible, a message indicates which of the two to update.

### Matching games between devices

Devices share a save when they have the same game, regardless of its file name:

- DS games must have the same code and header. This distinguishes regions, revisions and most
  modified games.
- GBA games must have identical contents, because modified games often keep the header of the
  original. A new version of a modified game therefore starts without a save.

Only `.sav` files are synchronized. Save states and `.dsv` files are not.

On consoles, the saves of some GBA games use a different byte order. They are converted
automatically, so that every device receives files in the format it expects. Files whose size does
not correspond to any GBA save type are ignored.

## Play time and last played

Play time includes only the sessions started from Conchiglia, because saves do not record it in a
common format.

**Last played** is the more recent of the last session and the last change to the save file. It
therefore includes sessions started elsewhere, but may be affected by copying a save.

## File check

The file check detects damaged headers and incomplete files. It does not guarantee the integrity
of a file, which would require a comparison with a checksum database.

## Updates

When it starts, Conchiglia looks for a new version on
[GitHub](https://github.com/getconchiglia/conchiglia/releases) and downloads it in the background.
When it is ready, an arrow appears at the top of the window: select it to close Conchiglia, install
the new version and open it again. This is not possible while a game is running or saves are being
synchronized.

| Installation | Update |
| --- | --- |
| Windows installer | Installed when the arrow is selected |
| macOS application, AppImage | Installed when the arrow is selected, or when Conchiglia is closed |
| Debian package | The arrow opens the download page |

A file is only installed if its size and its SHA-256 checksum match those published with the
release. On macOS, the signature of the application is also checked. The version in use is replaced
only when the new one is complete, and settings and saves are not affected.

On macOS, the application must be in a folder that can be modified, such as *Applications*. If it was
opened from the disk image or from the folder of the downloads, the arrow opens the download page.
After an update, macOS may ask for permission to use the webcam again.

To disable automatic updates, clear **Update automatically** in the settings, which also contain the
version in use and a button to look for a new one.

## Data and privacy

Settings, statistics, covers and the library index are stored in the following folders:

| System | Folder |
| --- | --- |
| Windows | `%APPDATA%\conchiglia` |
| macOS | `~/Library/Application Support/conchiglia` |
| Linux | `~/.local/share/conchiglia` |

Set the `CONCHIGLIA_DATA_DIR` environment variable to use a different location.

Conchiglia connects to the internet only to download covers, which sends the four-character game
code to the database, to reach the configured synchronization server, and to look for new versions
on GitHub, which receives the version in use. It does not collect usage data.

The webcam is used only while the connection window is open and after **Turn the webcam on** is
selected. Its pictures are examined on the computer and are neither stored nor sent.
