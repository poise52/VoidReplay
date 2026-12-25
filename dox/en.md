[English](en.md) · [Русский](ru.md) · [简体中文](zh-CN.md) · [فارسی](fa.md)

# VOID // REPLAY

Save the last seconds of gameplay with one key or record an entire match on Windows 10 2004+ or Windows 11 x64. VOID runs in the system tray. Pick a game, adjust audio and review clips directly in the overlay.

**[Installer 0.21.0](https://github.com/kiora12/VoidReplay/releases/download/v0.21.0/VoidReplay-0.21.0-Setup-x64.msi)** · **[Portable ZIP](https://github.com/kiora12/VoidReplay/releases/download/v0.21.0/VoidReplay-0.21.0-win64.zip)** · [Latest release](https://github.com/kiora12/VoidReplay/releases/latest) · [All versions](https://github.com/kiora12/VoidReplay/blob/main/.github/versions.md)

> **Extract the entire ZIP first.** Right-click the archive, choose **Extract All** and open `VoidReplay.exe` from the extracted folder. Running it inside the archive may cause an `avcodec-62.dll` error. Keep the EXE and DLLs together and create a desktop shortcut if needed.

In 0.21.0, open **Appearance → Language**. In the overlay, open the gear menu first. The default Russian labels are **Оформление → Язык / Language**. Your choice applies to the app, overlay, tray and notifications and survives a restart. Persian switches to a right-to-left layout while keeping video and thumbnails in their original orientation.

## Your first clip

1. Open VOID from the Start menu after installing the MSI, or from the extracted folder.
2. Under **Capture**, choose the game window or a monitor. Monitor capture can include other windows and notifications.
3. Enable **Instant replay**, let the buffer fill and press **PgDn** after the moment you want to keep.
4. Open **Gallery** in the app or **Clips** in the overlay.

| Action | Default shortcut |
| --- | --- |
| Toggle overlay | **Ctrl + Alt + V** |
| Save clip | **PgDn** |
| Start or stop recording | **F9** |
| Previous or next frame while paused | **`,` / `.`** |

Change the first three shortcuts under **Hotkeys**. The Russian equivalents of comma and period are **Б** and **Ю**.

![VOID overlay widgets · illustration](../assets/widgets-en.svg)

*VOID overlay widgets · illustration*

## Customization

- **Game profiles.** Set resolution, frame rate, bitrate and replay length per game. Choose automatic encoding, NVIDIA NVENC, AMD AMF, Intel Quick Sync or software encoding.
- **Audio.** Record the game and microphone on separate tracks. Voice filters include noise reduction, compression and peak limiting.
- **Overlay.** Move widgets and change their scale, opacity and color. Potato mode captures clips at 720p30 on slower PCs.
- **Gallery.** Trim clips, mix audio tracks and save a separate copy. Set a file size limit for Discord and share the result yourself.

## Installation and updates

In 0.20.0, open **Обновления → Проверить обновления → Скачать обновление** (Updates → Check for updates → Download update). Save any replay you want to keep, stop recording and choose **Установить и перезапустить** (Install and restart). For 0.19.1 or earlier, install the MSI or extract the ZIP into a new folder. Automatic checks are off by default.

VOID verifies the release manifest signature and package checksum. The installer and EXE have no Windows Authenticode signature. [SHA-256](https://github.com/kiora12/VoidReplay/releases/download/v0.21.0/SHA256SUMS.txt)

In exclusive full screen, opening the overlay can briefly freeze the picture. Use the clip shortcut in the game to avoid a display mode change.

## Windows 10

VOID needs the x64 edition of Windows 10 version 2004 (build 19041) or later. On older builds it shows a message and exits. Run `winver` to see your build number.

- **Capture border.** Windows draws a yellow border around a game window while it is being recorded. Windows 10 cannot turn it off because the setting first appeared in build 20348. To record a full-screen game without the border, choose the monitor. VOID then uses DXGI Desktop Duplication. The desktop is recorded through Windows Graphics Capture, with the border. DXGI capture leaves out the mouse pointer drawn by Windows. A cursor drawn by the game itself stays in the clip.
- **Blur.** Overlay widgets have a plain translucent background without the system blur. The same applies to Windows 11 before 22H2 (build 22621).
- **Game audio.** Microsoft officially lists build 20348 for capturing the audio of a single app. It usually works on Windows 10 2004 and later. If Windows does not provide the game audio, recording continues without it and VOID shows a warning. VOID never switches to system audio on its own, so other people's conversations stay out of your clip. You can select **All Windows audio** yourself.
- **Panel and log.** If the panel fails to open on the graphics card, VOID tries software rendering once. If that also fails, a window shows the reason and the path to the log, `%LOCALAPPDATA%\VoidReplay\void.log`. At startup the log records the Windows build, graphics cards and selected renderer. If Windows cannot hide VOID windows from capture, the panel closes while a monitor is being recorded.

## Help and development

[TESTS](../TESTS.md) · [THIRD-PARTY](../THIRD-PARTY.md) · [VERSIONING](../VERSIONING.md)

[Report a bug](https://github.com/kiora12/VoidReplay/issues/new) · Include your VOID version, game, display mode, GPU, encoder and steps to reproduce. Remove personal data from logs and screenshots before sharing.

# Full guide · 0.21.0

> The detailed guide below is machine-translated from [Russian](ru.md).

Game recording and instant replay for Windows 10 2004+ and Windows 11 x64. Open Capture, select the game, enable Replay and press **PgDn** to save a clip. By default, **Ctrl+Alt+V** opens the overlay and **F9** starts or stops recording. Check **Hotkeys** for your bindings.

## Updates

1. Choose **Updates** in the sidebar. In the overlay, open the gear menu and select the same tab. On narrow screens look for the down arrow above the line.
2. Select **Check for updates** to see the available version, changes and download size. If the channel is unpublished, VOID reports that the release is unavailable.
3. Choose **Download update**. You can cancel at any time. Minimizing to the tray keeps the download running. Quitting VOID requires starting the download again.
4. Finish recording and save any replay you want to keep. Select **Install and restart**. Unsaved history is cleared. VOID starts in the tray and resumes replay on the previous source or waits for it. Disabled replay and startup options stay disabled.

The portable ZIP extracts to a sibling folder named `VoidReplay-X.Y.Z-x64`. The previous folder is kept. If the destination already exists, the update stops. Windows Installer updates MSI installations in the default location under your Windows profile. Moving the installed folder manually may cause VOID to treat it as portable.

**Offline updates.** Place `VoidReplay-update.json` and the ZIP or MSI from the same release in one folder. In Updates choose **From file** and select the JSON. VOID verifies the publisher signature, version, package size and SHA-256. Only newer versions are accepted. Versions up to 0.19.1 lack this page, so install the MSI or extract the ZIP manually the first time.

**Network access.** Automatic checks are off by default. You can enable daily checks. VOID fetches release information from GitHub Releases for `kiora12/VoidReplay` and packages from GitHub distribution servers. You decide when to download and install. No clips, profile data or game lists are sent. No GitHub login is needed. VOID checks update signatures internally. The installer has no Windows Authenticode certificate.

## Overlay in full-screen games

Press the designated overlay key in the game. The VOID widget opens above the game. Close them with a re-press or cross on the top panel. If you've switched to another application, VOID will close the widgets and leave the focus where you went.

In exclusive mode, Windows can temporarily transfer the output of an image to a system window manager (DWM). VOID shows the contents of the game window behind the widgets. When you go from 4:3 to a wide desk on the sides, black fields are possible. When VOID is closed, the focus returns to the same game window if it's still available. VOID doesn't change the game's permissions or settings, it doesn't load code into its process.

In version 0.19.1, VOID starts preparing a game image at the same time as the interface is launched. Repeat pressing during launch requests closure, the third cancels it. As soon as Windows allows you to safely restore game control, VOID will shut down the widgets. When the panel is activated, a hot key sends the closing command directly to its window. After the shutdown, the interface discharges, replay continues to work in the system tray.

For the smoothest clips, save the selected key moment without opening the panel. Windows may temporarily display an old frame or desktop when changing video mode. VOID is sealing up transition footage and waiting for the flow to resume. As long as there's no fresh footage, the last picture in the video may be delayed. The replay buffer is maintained, the system sound and the microphone on is running on the original time scale. In " On the entire screen in the window " the video mode is usually not required.

The work depends on the game, the driver and Windows. The overlay cannot guarantee exclusive mode if the game minimizes on focus loss, desktop composition is unavailable or protected content is displayed. Storing the clip on a hot key works separately from opening the widget.

## Clip editing and diagnostics in 0.18.0

In the app or overlay choose **Gallery → clip → Save segment**. Playback pauses. Find the first frame with the comma and period keys (Б and Ю on a Russian keyboard) or the arrows next to Play. Select **Current frame** under Start. Set End to the first frame after the segment. You can also enter times in seconds.

| Mode | Result |
| --- | --- |
| Fast copy | Copy without re-encoding. The start may shift to the preceding keyframe. |
| Precise trim | MP4 with recoding H.264 and preserving intervals between the selected frames, up to 1920×1080 when horizontal output. The quality depends on the source and re-coding. |
| For Discord | Local MP4 with a limit of 1 to 500 MB. Reducing the size can reduce the resolution or frequency of images. If the fragment cannot fit, VOID will propose to reduce it or increase the limit. |

The last two modes are Vertical 9:16 and Mixer. Drag the light frame to the video or insert " Settings ". The selected area remains the same throughout the section. Maximum vertical size is   1080×1920.

The mixer combines up to four tracks into one 48 kHz AAC stereo track. It initially selects the track playing in the viewer. Playback volume does not affect export levels. If the player is muted, the MP4 editor initially selects No audio. With separate tracks, set the combined mix to 0% before enabling the sources you want. This lets you remove chat or lower the microphone without doubling the audio. Game and voice cannot be separated from a single mixed track.

The result is stored near the source. The original file remains unchanged. Nothing goes to Discord. Before you publish, make sure that only the appropriate sources are heard.

### If playback stutters or freezes

1. Press Flat under the video. In the narrow window, this is a button with a pulse next to " Copy File ". The VOID will show the frame rate, 99th percentile of intervals, the number of intervals longer than 50 ms and the longest gap. The first 32,000 packets of all flows are checked for the long record, and the length of the verified section is taken separately. It's a file measurement. They don't show the FPS of the game.
2. If there are even timestamps and suspicion of hanging, click Check the image. VOID will locally compare eight shorter frames per second on a plot of up to 32 seconds around the player's position. The verifier temporarily uses the processor. Closing the tape cancels it.
3. The K-Moment button is flipping for half a second to the location. Movement is estimated to be approximately. The menu, pause, or download screen may also appear stationary. For another section of the long video, move the slider and replay the check. When the gallery opens, the check does not start.

## Fixes in 0.17.4

- On the full screen, when you capture the monitor, VOID reopens Windows Graphics Capture. If the footage stopped coming, the image froze during play or WGC is unavailable, VOID tries DXGI on the same monitor. The encoder, the accumulated replay and the sound tracks continue to work when the source of footage is replaced.
- To detect the hanging even at fresh timestamps, VOID checks five small areas on the screen up to four times a second. The verifier works locally in full screen mode. Screenshots are not stored. On a completely stationary stage, when actively inserted, it is possible to switch to DXGI.
- When you're in a busy line, outdated sound levels and diagnostic lines no longer stop the capture. If the queue does not receive video or audio, VOID reports the problem.
- The version is also displayed in EXE properties. See [VERSIONING.md](../VERSIONING.md) for version numbering after 0.1.24.

## New in 0.1.24

- Fixed a reboot failure after closing the previous playback stream. I've checked the sequence with a frame view and reopened the clip.

- Fixed the uneven selection of frames when the source frequency is twice as high as the recording frequency. Returning to normal rhythm after a delay, the VOID takes into account the time rounding down to microseconds.
- When the monitor is captured via DXGI, the program allows Windows to combine interim screen updates while the frame is encoded. If the footage is already late, the capture continues without further delay. Resolution, bitrate and FPS limit of the game remain the same.

## New in 0.1.23

- When the full-screen capture is temporarily disabled, the VOID tries to connect to DXGI again after 450 ms. Repeated refusal increases the interval to five seconds. WGC is used while waiting. As long as the game and Windows are switching mode, a video pause is possible.
- To prevent a short card load from switching capture until the end of the game, VOID checks landings three times in a row with an interval of two seconds. When the staffing is completely stopped, separate checks are carried out.
- At the time of recording audio and video, VOID recordings the corresponding streams in the Windows multimedia planner. When the capture service is unavailable, it operates on a regular basis.
- If only the previous fragment was saved during pause, the notification specifies " Clip is saved · before pause ". That means there were no new footage by the time we clicked.

## New in 0.1.22

- In   On the entire screen in the window, the monitor capture starts with WGC. With long passes during the game, VOID tries another way to capture. The resolution, frequency and bitrate settings are kept.
- When the permission changes, the VOID discards a delayed old-size frame and reconnects the source. If the whole session is over, VOID tries to restart the on-up replay on the same monitor. In this case, the buffer is filled from scratch.
- In exclusive mode, the VOID checks active play when pressing a key and before displaying an overlay. If you've changed windows during this time, replay the call in the correct game.
- The filling calculator in the app and overlay is limited to the selected length. The file may have a small backup to the nearest previous key frame. If the data is missing or the file has not been checked, VOID will report that the video has not been saved.

## New in 0.1.21

### Video and replay

- The game profiles. Run the game, open " Video and replay " in the app or " Video " in the overlay, update the list and select the program. It's a resolution, 30, 60 or 120 frames per second, bitrate, length of video and accelerated encoding. VOID compares the full path to the program with each new window capture. Two files with the same name from different folders can have different settings. For the monitor, common parameters are used.
- The " Count as a game " item adds a window to the auto-definition with restrictions for service programs and browsers. " Exclude " prohibits automatic selection. You can still choose this window manually. Both parameters only change the search rules. replay is included in " Confirmation ".
- Balanced uses 1080p60 at 20 Mbps, Quality uses 1080p60 at 35 Mbps, and Light 60 uses 1080p60 at 25 Mbps with accelerated encoding. Potato temporarily replaces all profiles at 720p30, leaving only clips and disabling heavy effects, as well as preview rewinding. Re-pressing returns the previous settings. Choose the encoder and set it up accurately at " Additional ". The actual frequency of footage depends on the source and equipment.
- **Capture test.** At the end of the page, when you replay or record, click " Check in 3 seconds ". Go ahead and say a few words, leaving the check open. She's checking for video footage and audio. The frame rate alone doesn't guarantee that the picture changes. If desired, save the ZIP with the text shown without tracks, video, audio or a full log. VOID's not sending anything.

### Microphone

Select the microphone under Audio. RNNoise suppression, the noise gate, compressor and limiter start off. When enabled they apply to the mix and separate microphone track at the next capture. RNNoise converts voice to mono. Before recording you can listen to a three-second test held in memory.

All roads are silenced, and the microphone's 0 percent shut down the sound, including a separate lane. The buffer that's already recorded stays the same. If the capture started without a microphone or the device went off, restart the capture after you have connected the microphone. When the device is lost, the recording continues without voice.

### Overlay

- Open the palette and select " All widgets and dashboards ". Below are three independent layouts and the option " Only a quick-acting panel ". The compact panel has reproductions, recordings, clips and a gallery.
- If you need a mini-indicator, please include it in the "Offering" section. It's off by default. Choose the angle of the screen and the opacity. The green dot represents a working replay, the red   video recording, the yellow   waiting, the gray   pause. The mark in the center means the microphone is off or unavailable. The notices are temporarily replaced.

### Gallery

- Hold the mouse over the miniature and move it for a preview. Put the video on pause for a frame view. The keys, i. (on the Russian keyboard B and Y) show the previous and next frame. If the focus remains on the game, use the player buttons.
- " Copy the file " places the original video with all the audio paths in the sharing buffer. To reduce the size, open " Save a fragment → For Discord ", select limit, one track, mixer settings or " No sound ". A copy is kept next to the original. You decide when to share the file.
- The warehouse opens on request. You can mark the clips as selected, check their location, set a recommended limit and search for individual byte copies. The limit and the indicator of free space serve as a clue. There's no automatic removal.
- Only authenticated VOID recordings that are not marked as selected can be transferred to the Recycle Bin. Third party files are deleted. As long as the recordings are in the Recycle Bin on this disk, they can be recovered without having to rewrite existing files. To clear up space, open the Recycle Bin in the Guide and delete unnecessary files yourself.

## Games and replay in 0.1.20

In the app or above, open " Contain ", open a list of sources, select " Automatic Game Definition " and turn on " replay ". You can do that before the game starts. When the VOID finds a suitable window, the game name will appear in the widget.

- VOID recognizes Deadlock, CS2, osu! and some of the games on Unity, Unreal and other engines. He checks the program and window type. If you're running a few games, put the right ones first. If the game is not recognized, select its window manually.
- Browsers, Task Manager and Discord are excluded from automatic selection. Discord can be selected manually. When you select auto-definition, the system sound changes to game sound. If the sound was off, it will remain off. Check the mike separately.
- VOID remembers the position of the switch " replay ". After it restarts, it waits for the game, the same monitor or the only window on the saved path to the program. The buffer is refilling. To cancel the wait, turn off replay. The video recording on F9 itself does not resume.
- To start with Windows, enable **Start VOID in the tray at sign-in** under Appearance. The version is at the bottom of that page.

## Widgets

Drag the widget by its title bar. The flash indicates the location after you release the button. For the exchange of seats, visit the centre of the adjacent card. To move it to a free space, bring it to the edge. If you're moving fast, the exchange zone is smaller. The grid takes into account the size of each card and the boundaries of the screen. Locked-in widgets keep priority.

## Full-screen games

For CS2, in the full screen, select Capture → Monitor and enter the game screen. In " Video and replay " leave " Auto " or specify your encoder. You can choose AMF on Radeon. Selecting the monitor means that in Alt+Tab, you'll see a desktop and other programs open on this screen. To capture one game, use the unlimited mode and select its window.

- When the monitor is captured, the VOID starts with Windows Graphics Capture (WGC). If the game stops returning fresh footage, Desktop Duplication (DXGI) serves as a backup mode. When the DXGI is temporarily turned off, the full-screen VOID works through WGC between attempts. The recording of the selected window is never switched to the entire display.
- When the VOID mode changes, it checks the monitor again and connects the source to the same encoder. There may be a short break during the transition. The open overlay no longer prevents you from moving to DXGI. As long as the VOID window filtering via WGC is not available, they can disappear from Discord broadcasts and screenshots to avoid getting into the video. If the monitor stops shooting when activated, VOID will try to restore the capture. In DXGI, a separate hardware indicator may be missing from the recording.
- Over CS2 in window mode without overlay frame opens without activation. The keyboard stays in the game. Close the overlay with hot keys, because Esc can work in the game. In the exclusive mode, control from the keyboard is available when the panel is focused. If the game holds the keyboard, use a mouse or change the combination on your desktop.
- After the permission is changed, the size of the overlay, click zones and widget substrate are recalculated. On the " Figure " screen, session passes are divided into transitions between size and encoder load. The calculator does not measure the game's FPS and does not take into account intervals when the source is not sending images at all.

## Choosing an encoder in 0.1.18

Open **Video and replay → Advanced → H.264 encoder**. In the overlay use the gear icon and the Video tab. Advanced settings show the current encoder. Changes apply when capture next starts. Save your clip before stopping replay.

- Auto is used when you first run and update from old versions. VOID tests the appropriate video cards in Windows priority order. If no hardware encoder is open, it tries the CPU and warns you to load.
- NVENC uses NVIDIA, AMF uses AMD, QSV uses Intel Quick Sync. You need H.264 support and a working driver to record it. If the equipment is not detected or there is no encoder in the assembly, the button is unavailable. The availability of a particular profile is checked at launch. Manual selection excludes automatic replacement.
- The CPU uses OpenH264. Capture and conversion of the image still requires a compatible D3D11 device with NV12 support. The processor model doesn't limit the choice. At high load, start with Potato Mode and MP4.

Balanced and Light 60 tune the selected encoder. Their respective settings are P4 and P2 for NVENC, Balanced and Speed for AMF, and Medium and Faster for QSV. CPU encoding switches between CABAC and CAVLC for H.264. Complex scenes may require dropping frames to meet the bitrate. Changing encoders preserves clip length and audio settings. WebM still requires conversion.

For the portable encoder test, extract the full ZIP, run `tests\encoder.cmd` and press Enter. Repeat with 3 for Radeon, 4 for Intel, 2 for NVENC or 5 for CPU. Only the test window is captured, without sound. The report shows the requested and actual encoders under `requested` and `actual`. Nothing is sent automatically. See [TESTS.md](../TESTS.md).

## Changes in 0.1.17

- If the selected window stops showing footage for 8 seconds, VOID waits for the display to resume. The rest of the story is available for preservation. When the source returns the key frame, the recording continues without passing on the time scale.
- If only the replay is turned on, after five minutes without input to Windows, video and audio processing will stop. Push the mouse or press a button and get back in the game. The normal recording doesn't fall asleep because there's no input. Manual shutdown, game closure and loss of device finish the session.
- In the   Video and replay section, select   Potato   for 720p30, 8 Mbps, and the fast mode of your chosen coder. In this mode, the normal recording, its automatic start, overlay animation and systematic widget blurring are disabled. Sound parameters and story length are preserved. To restore the normal profile, turn off mode. The coding and format parameters are applied when the next capture is launched. Save the right time before rebooting.
- Below is the format selection. MP4 is used by default. MKV and MOV store the H.264 and AAC source streams. For WebM, VOID in the background re-encodes video to VP9, and audio to Opus. It takes time, space for a second copy, and it can reduce the quality. If the new recording is not converted successfully, the VOID leaves a verified MP4 file. For the minimum load, use MP4.
- The video settings display the profile. The name of the video card is deleted. The technical log is filled with an actual adapter when the capture starts.
- The overall theme and accent are synchronized with the overlay palette, editor and panel. Changing a common color discards individual colors, keeping sizes and positions. For exceptions, then select the widget in the palette.

## Changes in 0.1.16

- The player saves the WinRT session when changing the clip. If the path or command is inaccessible, a warning will appear and you can continue your search.
- The hot key takes into account the switch between the panel and overlay through the buttons. The Alt+F4 closing command is maintained even when the line is full.
- VOID repeats the glass substrate settings after Windows fails and controls their position relative to widgets.
- If the VOID is not cut or restored, it will remove the temporary copy. The original recording stays in place. If there's no game name on the record, a copy gets the folder name.
- Cutting and opening the video in an external player or Driver checks that the file is in the selected library.

## Interface

The overlay includes all six VOID sections, including keyboard settings, auto boot and record folders. Open the six to change parameters, and the palette to shape widgets. The main app stays in the system tray.

VOID is a native app for Windows 10 2004+ and Windows 11 x64, based on the VoidReplay 0.1.5 archive from Telegram with the fix2 patches. The 0.1.7 panel and widgets were rebuilt with egui 0.38.1 and eframe 0.38.1. Graphics use wgpu and DirectComposition on DirectX 12. The app uses no HTML, JavaScript, WebView2 or browser process.

## Quick start

1. Run the MSI and open VOID from Start. For portable use, extract the entire win64 archive. Keep `VoidReplay.exe` beside its DLLs, `ffmpeg.exe` and `ffprobe.exe`. If an older version is open, first save the clip, finish recording and exit from the tray.
2. Choose the game window under **Capture**. Selecting a monitor also prompts for an audio mode and records other visible windows.
3. Enable replay and press **PgDn**. VOID saves the available history up to that moment. Set the duration under **Video and replay**. If too few new frames have arrived, repeated presses are ignored for up to three seconds.
4. **F9** starts or stops recording. **Shift+F9** pauses or resumes it. **F10** adds a marker. Change bindings in **Hotkeys**.
5. **Ctrl+Alt+V** opens the overlay. **Esc** or the close button on the top bar hides it. VOID stays in the tray. Click its tray icon to open the main window.
6. Select a video in **Gallery** or the **Clips** widget. Each clip starts at the beginning with sound and loops at the end. Scroll with the mouse wheel. Thumbnails for visible and nearby rows load in the background.

## Background operation and exit

One background process, `VoidReplay.exe`, handles the tray icon, hotkeys, notifications and recording in your Windows session. Use `VoidReplay.exe --tray` to launch directly in the tray. Automatic recording is configured separately.

When you open an overlay or a dashboard, the second VoidReplay.exe process appears in the task manager. It's interfacing and playing video. When the panel is folded in the system tray or when the overlay is closed, this process is complete. Replay history continues to accumulate. The first time an interface appears after downloading may take a fraction of a second.

To quit completely, save your clip and choose **Exit** from the tray menu. Unsaved replay history will be lost.

## Overlay controls

- Settings → Hotkeys. Click on the line " Open or close the overlay ", type Alt+V and click Enter or " Save ". If the combination is busy, choose another one. When the monitor is recorded, PgDn acts globally. When you select a game window, it should be in focus if the Global keys are off. You need an active replay to save the video.
- Settings → Appearance. Turn on " Run VOID in the system tray when you enter Windows " to add a tag for the current user. Initially, the auto start is off. For automatic recording of the selected game, there is a separate parameter in " Video ".
- Manual update of the portable version. Extract `VoidReplay-X.Y.Z-x64` next to the old folder. Quit the old version from the tray and start the new one. On the first launch, it will carry its existing auto-start tag. The off-start will remain off. Running an older version won't bring the tag back. If you change the location or name of the folder, enable auto-start at a new location via " Officiation ".
- Gallery → Change the folder or Video → Record Folder → Change. Select the root directory. Inside the VOID, it will create or reuse an application subfolder such as deadlock. To capture the window, the name is taken from the process, for monitor   from the active application at the command moment. If the application cannot be identified, " Desktop " is used. The new route applies to the next session. The old clips stay in place. The gallery reads videos with any name, including NVIDIA App recordings. In a normal folder, there are three levels of subfolders checked, one at the root of the disk. Hidden, systemic and linked folders are omitted. For a deeply embedded collection, indicate its directory.
- Settings → Video → Capture border. VOID requests a capture without a yellow frame at each launch. If Windows has left the frame, click " Allow ", confirm the system request when it appears and restart the capture. On Windows 10 the border [cannot be turned off](#windows-10).

## Watching clips

- The gallery shows MP4, MOV, M4V, WebM, MKV, AVI, TS, MTS, M2TS, WMV, ASF, MPG, MPEG, MPE, M2V, VOB, OGV, FLV, F4V, 3GP, 3G2, MXF, DivX, QT, HEVC and H264. Miniatures and length of third-party files are requested as they scroll. The container format alone does not guarantee support for all codecs. If Windows can't get the first shot, VOID tries to make a temporary copy of H.264/AAC via local FFmpeg. Closing the player cancels the training. The source file stays in place.
- Double-click on the video, press F or turn button to view the entire screen. Esc returns to the player window. The rest of the widgets are hidden in the overlay for viewing. Full-screen output is limited to 1920 × 1080 with preserved proportions.

- Click Video or Probe to pause the video or continue. Use the time scale and labels to wrap. The arrows ← and → move the view by 5 seconds.
- The slide changes the player's pitch. Press the speaker to turn off the sound. If there are multiple tracks, the player starts with a common mix. In the menu next to the speaker, you can select one of the available tracks.
- In " All Windows sound " the player's sound can be entered into the next clip. To capture the game sound only, select " Play Sound " before starting the replay. When playing with the headphones, make sure that the microphone does not pick up the sound of speakers.
- In " Save a fragment ", you can specify the beginning and end of an excerpt and save a separate copy. If you cut a third-party video quickly, some tracks may not be compatible with the copy container. The original remains. A button with an arrow in the title opens it on the outside player.
- Esc is closing the view. When the overlay is closed or taken out in the system tray, the reproduction stops.
- The player uses Windows.Media.Playback, Direct3D 11 and wgpu texture up to 960×540 with proportions preserved. The restriction applies to viewing in the window. The original video and capture settings remain unchanged. Windows N requires the system components of the Media Feature Pack.

## Appearance

Select a theme and accent color in Appearance. Notifications above other windows are enabled by default. Use the adjacent Test button to preview them. Liquid Glass uses gradients, translucency and edge highlights.

In the palette, select " All widgets and dashboards ". Change the material, accent, scale or opacity of all cards together. Other properties are not discarded. You can choose a separate widget from the same list. To move it, pull the title bar.

- Wipe only under widgets includes local Windows Wipe. When the effect is turned off, the substrate is removed and the game remains visible between the cards. The system parameters of transparency do not change.
- The opacity changes the background, leaving inscriptions and buttons legible. Below 85% for the top panel and 79% for the VOID widget clears its system substrate. So there's no dense rectangle under a transparent card.
- The game's darkening is customized separately. With 0% clicks between widgets, they're transferred to the game. With a non-zero value, the overlay intercepts a click on a darkened background. The old obscurity is down to 0%.
- The animation of the appearance is active from the next opening of the overlay.

The " Show all the VOID on screenshots and in Discord " in " Design " controls the panel, overlay, player, substrate, and notifications. For Discord Capturing a separate game window does not include other windows. When the VOID monitor recordings, it waits for confirmation that its windows have been deleted from the record. If Windows doesn't support the filter, VOID will keep windows hidden from being captured.

## Data and storage

VOID uses `%LOCALAPPDATA%\VoidReplay\settings.json` and the recordings folder defined there. By default, the recordings are in the system folder " Video " in the VoidReplay directory. When you launch, the window and chat IDs are discarded. The auto-record only works for a clearly selected application. The separate VoidReplay-TG-0.1.5 test profile is not rewritten.

## Metadata embedded in videos

By default, VOID stores the finished record in one MP4 file. In MOV, the data is stored in UUID, in WebM and MKV in VOID_REPLAY. Game name, date, duration, original file name and tags are stored inside. When the original MP4 is transferred or sent, this information is transmitted along with the video. A third-party video editor or service may remove the VOID service block when repackaged or compressed.

The record is first created as a temporary.partial.mp4 file. After checking the recordings and tags, VOID publishes the file in the selected format. If the recording is interrupted, the remaining temporary file may be useful for recovery.

### Older recordings

If a video has no embedded data, Gallery still reads the matching JSON sidecar. Browsing does not modify files. To migrate markers in another library once, exit VOID from the tray, open PowerShell in the folder containing `VoidReplay.exe` and supply the full library path.

~~~powershell
$library = 'D:\Видео\VoidReplay'
$job = Start-Process .\VoidReplay.exe -ArgumentList ('--migrate-metadata "{0}"' -f $library) -PassThru -Wait
$job.ExitCode
Get-Content "$env:LOCALAPPDATA\VoidReplay\void.log" -Encoding UTF8 -Tail 10
~~~

VOID processes finished videos in the selected folder and its immediate subfolders. Leave enough space for a copy of the largest file. VOID compares the source bytes, checks video, audio and duration, preserves the modification date and replaces the file in place. It deletes only the matching JSON after reading the metadata back from the final MP4. Conflicting markers keep the JSON alongside the video. Rerunning skips migrated files without JSON. Exit code 0 means success. See the log for errors.

## Uninstalling VOID

Quit VOID from the tray. For MSI installations go to **Windows Settings → Apps → Installed apps → VoidReplay → Uninstall**. For portable installations first check that your recordings are outside the extracted program folder, then delete that folder.

## Building from source

Install rustup with the `x86_64-pc-windows-msvc` target, Visual Studio Build Tools with C++ x64 and Windows SDK, VC Redist and LLVM with libclang.dll. The build uses `Cargo.lock`, and `rust-toolchain.toml` pins the Rust version. Run these commands in PowerShell from the source root.

```powershell
$env:LIBCLANG_PATH = 'C:\Program Files\LLVM\bin'
.\build.ps1
.\dist\VoidReplay.exe
```

The script downloads the pinned FFmpeg 8.1.4 build and verifies its SHA-256. Alternatively, point `FFMPEG_DIR` to an x64 shared build containing include, lib, bin and LICENSE.txt. Build `tests/fixture.cpp` separately only for capture tests.

See [TESTS.md](../TESTS.md) for checks. Dependency details and licenses are in [THIRD-PARTY.md](../THIRD-PARTY.md) and the portable build’s `licenses` folder.
