# To do

Changes waiting for the next release; they get bundled together.

(Nothing waiting.)

## Fixed, for the next release

- Recipe Box could quit unexpectedly while a file picker (Add Files… and others) was open on a Mac.
- New recipes typed into the form go through the AI like any other, visibly; Re-run AI works on them too.
- Failed is only a flag: a failed recipe can be edited and printed, and the flag cleared. Notes can be dismissed.
- A Re-run AI that doesn't work leaves the recipe as it was, instead of replacing it with the basic parser's version.
- The toolbar's four buttons are now one Actions menu. Add URL uses the address on the clipboard, and is grayed out when there isn't one.
- Export Recipe, for one recipe or the ones checked in list view: a zip with a folder per recipe (its data and photos). Import brings them in, with the duplicate check, and never replaces a recipe.
- Failed recipes can't be added to groups.
- New Recipe warns about a duplicate title as you type it.
- Recipe stubs: a checkbox in New Recipe and Edit, "Include stubs" by the search box (off by default), titles in italics. They always show in groups, and the AI leaves them alone.
- A group opens to its recipes. Its Ingredients view has checkboxes and an Add to Shopping List button.
- Shopping list: drag one item onto another to combine them, with Undo.
- Web viewer: groups open to their recipes, and stubs show in italics there.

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
