# To do

Changes waiting for the next release; they get bundled together.

- **ChatGPT (OpenAI) as an AI choice**, next to Gemini and Claude: its own key in the password store, the model picked automatically from those that read images, and a link in the guide to where keys are made. The OpenAI-compatible code used for local servers already does most of the work.
- **Mac: the "allow local network" prompt.** The first connection to a database server on the home network fails while macOS asks for permission; it works on a second try. Retry once after the prompt, or say what's happening.
- **Deleting without the "are you sure?" popup.** Delete happens at once, with a notification that it was deleted (and an Undo in it). Deleted recipes go to a recycle bin, where they can be restored. Anything in the bin longer than 30 days is removed for good the next time Recipe Box starts; no background monitoring needed.
