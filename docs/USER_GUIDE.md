# Recipe Box Help

Recipe Box keeps your recipes in one tidy, searchable place without making you type them in. Drop in a Word file, a PDF, a web address, a photo of a recipe card or a scanned cookbook page, and it turns each one into the same clean recipe card: a title, a short description, a facts bar (oven, time, servings), the ingredients, numbered steps and notes.

The idea is simple: **Recipe Box does the work, and you fix what it gets wrong.** It makes its best guess at everything (the title, the category, which photo goes with which step) and hardly ever stops to ask. When a guess is off, one or two clicks put it right.

## Adding recipes

Drop things on the window, or use the **Actions** menu at the top:

- **Drop files** anywhere on the window. Word (.doc and .docx), PDF, RTF, plain text, web pages saved as HTML, OpenDocument, and photos (JPEG, PNG, WebP) all work. Drop as many as you like at once.
- **Add Files…** opens a file picker, for the same kinds of files.
- **Scan…** scans a recipe straight from your scanner. It's off to begin with, because it doesn't work with every scanner. See "Scanning" below.

- **Add URL** adds the recipe at the web address you've copied, with its photo. Copy the address in your browser first; until there's one on the clipboard, **Add URL** is grayed out. You can also just press Command-V (Ctrl-V on Windows) anywhere in the window. (Right-clicking any text box in Recipe Box gives Cut, Copy, Paste and Select All.)
- **Paste Recipe…** opens a box where you can paste recipe text copied from anywhere: an email, a web page, a document.
- **New Recipe** is for typing one in yourself (see below).
- **Import…** brings in recipes that someone exported from their Recipe Box (see "Exchanging recipes").

Adding is instant. Each new recipe shows **Processing…** while it's being read, and you can keep adding more or browse in the meantime.

**Typing in a recipe.** **New Recipe** opens a short form:

- **Title.** If it looks like a recipe you already have, a note says so as you type. It's only a warning.
- **Recipe Stub:** check this for a recipe you know by heart and don't need to write out (see "Recipe stubs").
- **Details:** anything you want in the tan box under the title, written any way you like: oven temperature, times, how much it makes. It's always kept there. The AI also adds any it finds in the recipe, so this can be left empty.
- **Photos:** add them with **+ Add Photos…**, drop pictures on the form, or copy a picture and click **Paste Photo**. The first one is the main photo.
- **Ingredients:** one per line. A line starting with **#** is a group heading, such as *# Frosting*.
- **Instructions:** one step per line. Numbers are added for you, and numbers you typed yourself are fine too.
- **Step photos:** put the cursor at the end of a step and add a photo with **+ Step Photo…** or **Paste Step Photo**, or right-click in the instructions and choose **Paste**. A marker like **[Photo 1]** appears where it goes, and the photo shows under that step. You can move a marker to another step, or remove a photo with its ×.
- **Notes.**

**Save** adds the recipe straight away, as you typed it, and puts it in line for the AI. The AI reads the recipe the same way it reads a dropped document and tidies it up: it fills in the tan box, a category, cuisine and description, and the usual step layout. Everything you put under Details stays in the tan box, step photos stay with their steps, and if you start editing the recipe before the AI finishes, your edits are kept. If the AI can't do it, the recipe stays as you typed it, with a note saying why.

**Recipe stubs.** A stub is a recipe that's incomplete on purpose: often just a title, so you can put it in a group when planning the week. You can add ingredients if you want them in the group's list. The AI leaves stubs alone, though **Re-run AI** still works. A stub's title is in *italics*. Stubs are hidden from the recipe list and searches unless you check **Include stubs** beside the search box, but they always show in their groups. To turn one into a full recipe, use **Edit**, fill it in and uncheck **Recipe Stub**.

**Possible duplicates.** If something you add looks like a recipe you already have (the same file, the same web address, or nearly the same text), Recipe Box asks before adding it. Choose **Add Anyway** or **Don't Add**. If a duplicate only shows up once the recipe has been read, the recipe gets a note saying which one it might duplicate, and you can delete either one.

**Sites that won't let Recipe Box in.** Some recipe sites only allow web browsers and turn Recipe Box away (the recipe then shows **Failed** with a "403" message). For those, open the page in your browser, find the site's **Print** button (nearly every recipe site has one, and it gives a clean page without the ads), then either save it as a PDF and drop that in, or copy the text and use **Paste Recipe…**. A PDF printed from a browser keeps the dish's photo, and Recipe Box reads the web address from its footer and uses it as the source.

## Scanning

You can always scan with your scanner's own software and drop the files into Recipe Box. **Scan…** saves you that step, if your scanner is one it can talk to. To try it, check **Add scan option to Actions** in Settings, then choose **Actions → Scan…**.

1. Put the page face down on the glass and click **Scan**. The page appears in the window, already turned the right way up.
2. Scan any other pages of the same recipe. For an open book, scan it, turn the book around on the glass, and scan it again.
3. Click **Add Recipe**. Everything in the window goes in together.

**Turn**, **Redo** and **×** fix a page that came out wrong. Closing the window keeps the pages until you quit Recipe Box.

### Will my scanner work?

Scanners don't all speak the same language. Many only understand their maker's own software, and no other program can use them without it. Recipe Box uses a shared language called **eSCL**, which Apple calls **AirScan**. It needs no driver or extra software, but the scanner has to know it.

**On Windows** there's a second way in. Recipe Box can also use any scanner that Windows itself can scan with, through the maker's driver. That includes older models and ones connected by USB cable. To check yours, open **Windows Fax and Scan** and click **New Scan**: if your scanner is there, it should work here too. If it isn't, install the driver from the maker's website first.

- **Likely to work:** printer-scanners from about the last ten years that connect by Wi-Fi or network cable. **AirScan**, **eSCL** or **Mopria** scanning in the specifications is a good sign. **AirPrint** is a hint, but it only promises printing.
- **Won't work on a Mac:** scanners connected only by a USB cable, and most older models, even good ones. They're not broken, and there's no setting that fixes it. On Windows they often work, through their driver (see above).
- **Only the glass is used.** Pages in an automatic feeder on top aren't scanned.

The quickest way to find out is to turn it on and choose **Scan…**. If your scanner's name appears, it should work. Trying does no harm.

### If your scanner isn't found

- Make sure it's switched on and awake, then click **Look Again**. Some take a minute to wake up.
- It has to be on the same network as this computer. A guest Wi-Fi network usually doesn't count, and a VPN can get in the way.
- On a Mac, Recipe Box needs permission to use the local network: **System Settings → Privacy & Security → Local Network**.
- On Windows, the firewall may ask about Recipe Box the first time. Allow it on private networks.
- Type the scanner's address in the window. It looks like **192.168.0.52**, and is usually in the network menu on the scanner's own screen.

If it still isn't found, it probably doesn't speak eSCL (and on Windows, has no driver installed). Scan with its own software, save as JPEG, PNG or PDF, and drop the files in. You get the same recipe either way, and scans of an open book are still flattened if you drop both in together as pictures (JPEG or PNG, not PDF).

## What the AI does

Recipe Box uses an AI model to read each recipe the way a person would. It:

- **Organizes the text** into the standard card: it finds the title, writes a one-line description, pulls out facts like oven temperature, time and servings, groups the ingredients ("For the sauce", "For the topping") and numbers the steps. It keeps the author's tips as notes, and it doesn't invent steps or amounts that aren't there.
- **Files it** under a category (Breads, Main Dishes, Desserts…) and a cuisine (Italian, Greek, Mexican…), and adds search words.
- **Reads photos and scans.** For a photo of a recipe card or a scanned cookbook page, it reads the printed or handwritten text.
- **Flattens open cookbooks.** Scan the open book, turn the book around on the glass, and scan it again. Drop both scans in together (or use **Scan…**), and Recipe Box makes two flat pages of them, without the dark shadow at the fold or the lamp's glare. One scan works too, but shiny pages may keep some glare. Other scans and photos are left as they are.
- **Spots several recipes.** If a document or page holds more than one, Recipe Box asks whether to make separate recipes, keep only the ones you check, or keep them together as one. **Re-run AI** asks again if you change your mind.
- **Places step-by-step photos.** On a scanned cookbook page, Recipe Box finds the photos itself, cuts them out, and has the AI read the text printed beside each one, which tells it which step the photo belongs to. Each photo then appears under its step.

**No AI? Recipes still go in.** Without an AI, Recipe Box uses a simpler built-in organizer. It works well on neatly laid-out recipes and roughly on messy ones, and those recipes carry a note saying so. Once an AI is set up, open the recipe and click **Re-run AI** to have it done properly. (Photos and scans need an AI to be read at all.)

**The AI can misread.** Scanned pages especially can come back with a wrong number ("4 eggplants" for "2", "¼ teaspoon" for "1"). Give new recipes a quick look, and use **Edit** to fix anything.

## Setting up the AI

Open **Settings** (top right) and look at the **AI** section. Choose one of four:

### Ollama on this computer

Free, private, and nothing leaves your computer. You need Ollama installed and a model that can read text; a model that can also see images lets it read photos and scans.

- Leave the **Ollama address** as it is unless Ollama runs on another computer.
- Pick the **Recipe model** (for text) and **Photo model** (for pictures). They can be the same model.
- If Ollama has no suitable model, Settings offers to download one.

A local model is only as good as your computer is fast: a larger model reads better but takes longer per recipe. Pick one that fits comfortably in your computer's memory. Models that "think" before answering (such as Qwen) are told to skip that step, since it only slows down reading a recipe.

### Another AI server

For people who run models in LM Studio, llama.cpp (llama-server), mlx-lm or a similar program instead of Ollama. Any server with the OpenAI-style API works, on this computer or another one.

- Enter the **Server address**. The usual ones are `http://localhost:1234/v1` for LM Studio and `http://localhost:8080/v1` for llama.cpp and mlx-lm. Click **Apply**.
- Most local servers need no **API key**; enter one only if yours asks for it.
- Pick the **Model** from the list the server offers. To read photos and scans, choose a model that can see images.

### Google Gemini, Anthropic Claude or OpenAI ChatGPT

Online services for computers without Ollama, or when you want sharper reading of hard scans and handwriting. You need an **API key**, a password-like code from the provider:

- **Google Gemini:** get a key at [aistudio.google.com/apikey](https://aistudio.google.com/apikey). Google offers a free tier with usage limits; it can be slow or busy at times, and Google may use what's sent on the free tier to improve its products. Linking a billing account removes those limits.
- **Anthropic Claude:** get a key in the [Claude Console](https://platform.claude.com/) under API keys, and add some credit to the account.
- **OpenAI ChatGPT:** get a key at [platform.openai.com/api-keys](https://platform.openai.com/api-keys), and add some credit to the account. A ChatGPT subscription (such as Plus) doesn't include API use; it's billed separately.

Then, in **Settings → AI**:

1. Choose **Google Gemini**, **Anthropic Claude** or **OpenAI ChatGPT**.
2. Paste your key and click **Save Key**. Recipe Box checks it right away and shows **Connected**, or says what's wrong.
3. A model is picked for you (a fast, inexpensive one); you can choose another from the **Model** list.

**What it costs.** Very little. A typical recipe costs around a penny or less; a photo or scan costs about twice that, since it's read and then organized. A hundred recipes typically cost about a dollar or less. All three providers show your usage and let you set a spending limit on their websites.

**If the service is busy,** Recipe Box waits and tries again on its own a few times before giving up. If it still can't get through, the recipe goes in with the built-in organizer and a note, and you can use **Re-run AI** later.

**Your key stays private.** It's kept in your computer's own password store (the Keychain on a Mac, Credential Manager on Windows, the keyring on Linux), for your login only. It is never put in the recipe database or in recipe files you share. On a Mac, you may be asked once whether Recipe Box may use the key; choose **Always Allow**.

## Browsing and searching

- **Search** (top left) looks through titles, ingredients, steps, notes and search words.
- **Category** and **Cuisine** in the sidebar narrow the list. Only categories that have recipes are shown.
- Switch between **Grid** (cards with photos) and **List** (title, category and ingredient names) at the top right of the recipe list. In List view, drag the dividers between the column headings to resize the columns; double-click a divider to reset it.

## The recipe page

- **Units** switches a recipe between **As written**, **Metric** and **US**. Weights, liquids, oven temperatures and pan sizes are converted; dry ingredients measured by volume (a cup of flour) are left alone, since converting them is guesswork. The choice is remembered for each recipe. Settings has the default for recipes you haven't set.
- **Edit** changes anything: title, description, facts, ingredients, steps, notes, category, cuisine, source and search words.
- **Category** and **Cuisine** at the bottom of the recipe are menus: click one to change it.
- **Add to Group** puts the recipe in a group (see below).
- **Print** shows the print dialog for the recipe card. **With Photos** includes the main photo and the step-by-step photos; **Without Photos** saves ink. On Windows, the card goes to your PDF program's Print command, or opens in it to print from there.
- **Export** saves the same recipe card as a PDF file. **PDF With Photos** includes the main photo and the step-by-step photos; **PDF Without Photos** saves ink. **Export Recipe…** saves the recipe itself, to import into another Recipe Box (see "Exchanging recipes").
- **Re-run AI** reads the recipe again (from the text it kept, or the web page; for one you typed in, from the recipe as it is now). Photos and your source note are kept. If the AI can't do it, the recipe stays as it was, with a note you can dismiss.
- The **trash can** in the corner of the card deletes the recipe straight away. A note at the bottom of the window offers **Undo** for a few seconds. Deleted recipes go to the **Recycle Bin** (in the bar at the bottom of the window, when it isn't empty), where **Restore** brings one back. Anything in the Recycle Bin for 30 days is removed for good the next time Recipe Box starts, and **Empty Recycle Bin** removes everything in it now.
- **Source** (shown at the bottom) is where the recipe came from: the web address, or "User-entered". You can change it in Edit, to "Mom's card box" for instance. It's never printed.

### Photos

The recipe page only shows photos. Click one to see it full size (the arrow keys move between photos), and right-click one, or use the button in the full-size view, to **Export Photo…** as a picture file.

Photos are changed in **Edit**, in its **Photos** section. Each one is labelled **Main** or **Step n**. Changes to photos take effect at once, not when you click Save, and each one has an **Undo** for a few seconds afterwards.

- **+ Add Photos…** adds pictures of your own, or drop pictures onto the window while editing. Dropping pictures on a recipe page asks whether they're photos of that recipe (Edit opens with them) or new recipes to read.
- Right-click a photo for:
  - **Crop…**: drag a box around the part to keep, then **Apply**. Handy for a step photo that came with a bit of text.
  - **Use as Main Photo**: the photo shown on the card and the PDF.
  - **Move to Step**: the step it goes with, or **None** to make it an ordinary photo.
  - **Remove Photo**.

## Groups and the shopping list

**Groups** collect recipes for a meal, a holiday or a week's cooking. Click **+ New** under Groups in the sidebar, then add recipes with **Add to Group** on a recipe, by right-clicking a recipe in the list, or by dragging a recipe onto the group's name. The same recipe can be in several groups. Right-click a group's name to rename or delete it.

Click a group to see its recipes. To take one out of the group, right-click it and choose **Remove from Group** (the recipe itself isn't deleted). Switch to **Ingredients** for every ingredient once, sorted, with the recipes that use it and the total amount, in Metric or US. Check the ones you need and click **Add to Shopping List**. Ones marked *on the list* are there already; adding them again adds to the amount. **Print**, **Copy List** and **Export PDF** take the ingredient list elsewhere.

The **Shopping list** is a single list for your next trip to the store. Right-click any ingredient, in a recipe or in a group's ingredient list, and choose **Add to the shopping list** (or **Add another** if it's already there; amounts are added together where they can be). On the shopping list you can change amounts, remove items with ×, click a name to change it (from "rind of 1 large orange" to the orange you'll buy; the recipe stays as it is), drag one item onto another to combine them (caster sugar onto sugar, say: the amounts are added and the name you dropped it on is kept), **Clear List**, and **Print** it with checkboxes.

## Exchanging recipes

To give someone a recipe, open it and choose **Export → Export Recipe…**. For several, switch to **List**, check the boxes in the **Export** column (they stay checked while you search), then choose **Actions → Export Recipes…**. Either way you get a zip file with the recipes and their photos. Send it however you like.

To bring one in, choose **Actions → Import…**, or drop the zip on the window. If a recipe looks like one you already have, Recipe Box asks before adding it, and it never replaces yours.

## Moving a whole recipe box

Recipe files let you move all your recipes between computers, for example to help someone whose computer has no AI:

1. On their computer: **Settings → Recipe files → Export All Recipes…** saves `recipebox.export`. Send it to the person with the AI.
2. On the computer with the AI: **Process Recipes for Someone…** opens that file, reads every recipe that needs the AI (including photos of recipe cards), and saves `recipebox.import`.
3. Back on their computer: **Import Recipes…** opens `recipebox.import`. Their recipes are updated in place, and anything they changed in the meantime is kept.

**Import Recipes…** also simply copies recipes from one Recipe Box to another, and **Export All Recipes…** puts them all in one file. For a backup, use **Back Up Now…** in Settings instead: it has your groups and shopping list too.

## Reading recipes on other devices (optional)

Recipe Box is complete on its own: everything is kept in a file on this computer, and that's all most people need.

If you'd like your recipes on a phone, a kitchen tablet or another computer, there's an optional web viewer. Recipe Box keeps its recipes in a PostgreSQL database on a server at home, such as a Raspberry Pi, and the viewer shows them in any web browser. You can search, filter and switch between Metric and US. Recipes show their photos and step photos. You can tap ingredients and steps to check them off, the screen can be kept on while you cook, and groups and the shopping list come along too. The viewer is read-only, so recipes are still added and edited here.

Setting it up means installing a database and a web server, and is meant for people comfortable doing that. The steps, and a setup script for Debian, Ubuntu and Raspberry Pi OS, are in `web/README.md` in the Recipe Box project on GitHub. Your server setup is yours to look after and troubleshoot, because no guide can cover every combination of system, database and web server.

Once the server is ready, connect Recipe Box under **Settings → Recipe database** (see below).

## Settings

- **AI:** described above.
- **Measurements:** the default units for recipes you haven't set (As written, Metric or US).
- **Scanning:** **Add scan option to Actions** puts **Scan…** in the Actions menu. It's off to begin with because it doesn't work with all scanners; see "Scanning".
- **Recipe database:** where recipes are kept. The standard choice is a file on this computer. Recipe Box can also use a PostgreSQL or MySQL server, so other computers can share the same recipes, and so the optional web viewer can show them (the viewer needs PostgreSQL). Choose the server type and fill in its details. The eye button shows the password as you type. **Test Connection** checks the server. Tick **Copy my recipes to it** to bring your recipes along, then **Switch to This Database** moves over and restarts Recipe Box. The server password is kept in the system password store, like API keys.

  **If you use a database server, you're largely on your own.** Setting it up, securing it, backing it up and fixing it are up to you. PostgreSQL is the one Recipe Box is used and tested with, and there's a setup script for it. MySQL and MariaDB should work, but they're not tested. If you don't need to share recipes between computers or use the web viewer, stay with the file on this computer: it looks after itself.
- **Recipe files:** export, import and processing for someone else, described above.
- **Backup:** **Back Up Now…** saves everything in one file: recipes, photos, groups, the shopping list and the Recycle Bin. **Restore from Backup…** replaces everything you have now with what's in a backup. What you have now is backed up first, then Recipe Box restarts. A backup works with any kind of database, so one made from a server can be restored to a file on your computer.
- **Settings file:** for moving to a new computer. **Export Settings…** saves your settings (the AI and its model, the database, measurements) to a file. On the new computer, **Import Settings…** reads it. Everything takes effect at once except the database: it's filled in under Recipe database, so you add its password if it has one and click **Switch to This Database**. API keys and passwords are never put in the file, so enter your API key again too.

To keep a copy of your recipes safe off the computer, you can also put the database file itself in a synced folder, such as Google Drive or OneDrive. Choose **This computer (SQLite file)**, click **Choose…**, pick a place in the synced folder, tick **Copy my recipes to it** and click **Switch**. With Google Drive on Windows, use its **Mirror files** setting rather than **Stream files**, so the database is a real file on the computer.

## Updates

When a new version of Recipe Box is out, it asks once when you open it: **Update Now** or **Not Now**. Update Now downloads it, checks that the download is genuine and complete, and restarts Recipe Box in the new version. Your recipes and settings stay as they are. Not Now asks again the next day.

**When a new version needs to change how recipes are stored,** it does that by itself the first time it starts. It makes a full backup first, and if anything goes wrong it leaves your recipes as they were. The last few of these backups are kept in the `backups` folder next to Recipe Box's settings, where **Restore from Backup…** opens.

**On a database server,** Recipe Box asks before a change that older versions can't handle. Saying yes affects everyone who uses that database: every other computer needs the new version of Recipe Box too, and the web viewer needs its new files copied to the server. Older copies stop and say they need an update, rather than risk damaging anything. A backup made with your server's own tools beforehand is a good idea.

## Troubleshooting

- **Windows says "Windows protected your PC" when installing.** Recipe Box isn't signed with a paid Microsoft certificate, so Windows warns about it the first time. Click **More info**, then **Run anyway**.

- **"AI: no text model" or "No AI".** Recipe Box can't reach a usable model. For Ollama, check that Ollama is running and that it can see its models (if they live on an external drive, the drive must be connected). For another AI server, check that it's running with a model loaded, and that the address in Settings is right. For Gemini, Claude or ChatGPT, open Settings to see the message, and check the key and your internet connection.
- **Mac: "macOS may be blocking Recipe Box from your home network".** The first time Recipe Box connects to a database server on your network, macOS asks whether to allow it. Answer **Allow**; Recipe Box keeps trying for a while as you do. If you clicked Don't Allow, turn Recipe Box on in System Settings → Privacy & Security → Local Network.
- **"This copy is too old to use it."** Another computer has a newer Recipe Box and upgraded the database you share. Nothing is wrong with your recipes: update this copy too. Recipe Box offers to do it if it can.
- **A recipe says it used the basic parser.** It went in while no AI was available. Fix the AI, then click **Re-run AI**.
- **Failed.** Open the recipe to see why. It's only a flag: a failed recipe can't go in a group, but you can still edit the recipe (saving clears the flag), or click **Clear** to remove it, or **Try again**. Web sites that block Recipe Box can be added with their Print page instead (see "Adding recipes").
- **The AI misread something.** Use **Edit**. For badly read scans, try a clearer scan, or a cloud AI, which reads hard pages better.
