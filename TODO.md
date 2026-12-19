# To do

Changes waiting for the next release; they get bundled together.

(Nothing waiting.)


## Fixed, for the next release

(Nothing yet. 0.3.0 released 2026-12-18.)

## Someday (big; not part of "do the to-do items")

- **Exchanging recipes between Recipe Boxes.** Nothing decided. For now it's Export Recipe and Import. Ideas so far: a go-between server (simple to use once it's running, but a pain for others to set up), or e-mail, sketched here:
  - **Share…** on a recipe opens a new e-mail with the recipe attached as a file (one recipe with its photos, in the same format as the export file). For people who read mail in a browser, save the file so they can attach it themselves.
  - The file has its own extension, `.recipebox`. Import still takes `.export` and `.import`.
  - Opening the attachment starts Recipe Box, which asks whether to add the recipe. Dragging the file onto the window does the same.
  - Duplicate check before adding: a recipe that's already in the box gets a warning and is never overwritten.
  - Recipes that arrive this way are starred or highlighted as newly received.
  - Mac: declare the file type and its icon in `Info.plist`. The system sends the running app an "open file" message, which probably needs a little native code (check whether winit passes it along).
  - Windows: the app registers the extension itself at startup, for the current user (no admin rights needed), because the updater only replaces the program and never runs the installer. The file's path comes on the command line. If Recipe Box is already open, the second copy must hand the file to the first instead of saying "already running". Test on a real PC.
- **An "In Progress" group (just an idea; don't start on it).** A special group for what's being cooked now. Recipes can be moved there from the recipe list or from other groups.
