[Script Info]
Title: moosub tutor
PlayResX: 1920
PlayResY: 1080
Languages: en
Editing: en
Side Column: note

[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
Style: Default,Arial,64.0,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100.0,100.0,0.0,0.0,1,3.0,0.0,2,40,40,40,1

[Events]

0:00:00.000 0:00:05.000 Default | Tutor
  en: Welcome to moosub. Press j to go to the next line.
  note: Each line is one step. Its text says what to try; this note says why. Nothing here is saved unless you :w it.

0:00:05.000 0:00:10.000 Default | Tutor
  en: j goes down, k goes up. Go back up once, then come down again.
  note: moosub is modal, like vim: in normal mode letters are commands, not text. The footer shows the mode.

0:00:10.000 0:00:15.000 Default | Tutor
  en: Fix the typo in this lime with x and i.
  note: Normal mode edits the current line's text in place. h and l move the cursor, w and b by word, x deletes a character, i types before the cursor until <esc>.

0:00:15.000 0:00:20.000 Default | Tutor
  en: Made a mistake? Press u to undo it, <c-r> to redo.
  note: Every change is one undo step, typing included. . repeats the last change on another line, as in vim (<c-.> in timing mode, where . and , step a frame; <a-.> and <a-,> step one anywhere).

0:00:20.000 0:00:25.000 Default | Tutor
  en: Press <tab> to move to this line's note, and <tab> again to come back.
  note: You are reading the note column. <tab> and <s-tab> step between the text and the note (and through every language a multilingual file has).

0:00:25.000 0:00:30.000 Default | Tutor
  en: Press o to open a new line below this one, type something, then <esc>.
  note: A subtitle is vim's line: j, k, dd, yy and p take whole subtitles, ddp swaps two. Its text rows (\N) are the screen lines: gj and gk go by row, g0 and g$ to a row's ends. In normal mode p puts, R types over the text, and <a-p> and <a-r> play.

0:00:30.000 0:00:35.000 Default | Tutor
  en: Type 3<enter> to jump to the third line, then G to the last one and gg back.
  note: A count before <enter> goes to that subtitle. <c-o> and <c-i> walk back and forth through the jumps you made. ma marks the spot: `a comes back to it, 'a to its line, and `` goes back to before the last jump.

0:00:35.000 0:00:40.000 Default | Tutor
  en: Search with /tim then <enter>; n finds the next match.
  note: / searches every column, and a match in another column takes the cursor there; /tutor/@a looks in the actor column only, /tutor/e lands on the end of the match (docs/SEARCH.md). Smartcase applies: all lowercase ignores case, any capital makes it exact.

0:00:40.000 0:00:45.000 Default | Tutor
  en: Press V, then j twice, to select three lines; <esc> leaves.
  note: Visual mode works on whole subtitles: gc comments them out, gs cycles their style, d deletes them. Leaving clears the selection; gv selects it again.

0:00:45.000 0:00:50.000 Default | Tutor
  en: Press T for timing mode, then <esc> to come back.
  note: Timing mode is for the video and the spectrogram: h and l seek, ; and ' go to the line's start and end, <enter> starts a line at the playhead. Open a video with :video PATH.

0:00:50.000 0:00:55.000 Default | Tutor
  en: Type :set and <enter> to see the settings.
  note: : opens the command line. <tab> completes command names, settings and file paths; <up> recalls earlier commands.

0:00:55.000 0:01:00.000 Default | Tutor
  en: Press <f1> for the keys of the mode you are in.
  note: The cheat sheet follows your own bindings. Press <esc> or q to close any popup.

0:01:00.000 0:01:05.000 Default | Tutor
  en: Press <c-x> and type "save" to find a command.
  note: The palette searches every command by name, key and description; <enter> puts the command on the command line. :help NAME explains one.

0:01:05.000 0:01:10.000 Default | Tutor
  en: Save your own work with :w PATH, and quit with :q.
  note: :e PATH opens a file, :oldfiles lists recent ones, :tabnew opens one in a new tab, :tabn and :tabp switch tabs. :q refuses to drop unsaved changes; :q! does not.

0:01:10.000 0:01:15.000 Default | Tutor
  en: That is the tour. Close it with :q! and open your own file.
  note: docs/RECIPES.md in the repository has longer walkthroughs. Coming from Aegisub? docs/AEGISUB.md maps its habits onto moosub.
