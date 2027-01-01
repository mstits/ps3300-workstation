# Security

**While the app is open, it runs a local server with no password or token, on purpose.** Any program
on your computer can connect to it, including one run by another user who is logged in. If you share
the computer, quit the app when you're done. Stop your MCP client as well: once the app is closed,
`ps3300 --mcp-stdio` sends its requests to whatever program answers on that port in the app's name.

## What the server accepts

The window and `ps3300 --headless` serve at `http://127.0.0.1:3300/mcp`, or on the port you choose.
The server listens on `127.0.0.1` only, so other computers can't connect to it directly.

It checks two headers on every request, whatever the path:

- **Host** must be `localhost`, `127.0.0.1` or `[::1]`. This stops a website that points its own name
  at your computer.
- **Origin** is where a browser says which site a request comes from. If it is there, it must be
  `http://localhost` or `http://127.0.0.1`, on any port. Any other site is refused, and so are an
  `https` address and the word `null`. A request with no Origin is accepted, because programs other
  than browsers don't send one.

What is refused gets status 403, or 400 if its Host is missing or can't be read. The log has the first
refusal at once, and after that at most one line a minute with the number refused.

A web page served from your own computer at one of those two Origin addresses passes this check. Your
browser still keeps it from opening a session or calling a tool: it asks the server for leave first, and
the server gives none.

## What a connected program can do

It can play the synth, record it, change the sound and some settings, and save files in the app's
folders, the presets folder and any save folder you added.

It can't overwrite a program stored in the synth, record your microphone, fetch saved microphone takes
or open files in a folder of yours until you allow each of these in the window. Each overwritten
program is first saved as a backup file. What you allow goes to every connected program, until
you stop it or quit the app. No program can turn off the speaker saver.

A program that is not the window follows the live microphone in a voice policy only while
**Microphone access for local assistants** is on. Without it the policy plays from the keys. A
policy that only a voice moves, or that uses **Vocoder**, is refused. No program can change where
**Vocoder** is heard either.

With that access off, a program can still read whether the microphone input is open and how loud it
is. That is one level figure in the app's status, and no sound.

These limits cover requests to the server. A program running under your account may be able to read
your files without asking it.

[Control and safety](docs/control-and-safety.md) and
[Microphone access](docs/clients.md#microphone-access) have the details.

## What counts as a security problem

- A website or another computer can reach the server.
- A request can write outside the app's folders, the presets folder and the save folders you chose.
- A connected program can turn off or get round the speaker saver.
- A connected program can get microphone audio, or read from a folder, without the permission it
  needs.

A program on your own computer connecting without a password is not one. For an ordinary crash, use
the **Problem** form.

## Report it in private

Please don't open a public issue. On the repository's GitHub page, open the **Security** tab and
choose **Report a vulnerability**. GitHub may label the tab **Security and quality**.

If that button is missing, open an issue that says only that you have a security report. Give no details
there: the maintainer will switch private reports on and ask you to send it that way.

Include the output of `ps3300 --version`, your system, the steps, and what an attacker could do with
it. Leave out private paths and recordings.

## What happens next

The maintainer reads the report and replies in that private thread. One person looks after the
project, so no response time is promised. Please keep the details private until a fix is out.
