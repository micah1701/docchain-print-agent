# Installing the Doc Chain print agent

The print agent runs on one Windows computer on the same network as your
printers. It collects controlled copies from Doc Chain, prints them and reports
back what printed. These steps take about five minutes and need a Windows
administrator.

**You need:**

- A Windows 10 or 11 computer (64-bit) that stays on during working hours and
  can reach your printers.
- An administrator account on that computer.
- A print agent key from Doc Chain. An organization admin creates it under
  **Printing > Print agents**. Doc Chain shows the key once, so keep it ready to
  paste.

## 1. Download the installer and its checksum

Download the installer from Doc Chain's documentation,
[docchain.app/docs/print-agent](https://docchain.app/docs/print-agent) (no
sign-in needed; the homepage and **Print agents** in Doc Chain link to it). The
same page shows the installer's **SHA-256 checksum**, a 64-character code like
this:

```
e18f011fefb9cbe87e85af157497db859024f6f220c591b98d7c0d139caa8cf7
```

Your browser may say the file "isn't commonly downloaded". If it does, open the
download's **…** menu, choose **Keep**, then **Show more** and **Keep anyway**.

## 2. Check the installer is the one Doc Chain published

The checksum is a fingerprint of the file. If even one byte of the download is
different (a damaged or swapped file), the checksum is completely different.

Open **PowerShell** (Start menu, type *PowerShell*). Then run this, changing the
path if you saved the file somewhere else:

```powershell
Get-FileHash "$HOME\Downloads\DocChainPrintAgent-0.1.0-x64.msi"
```

Compare the **Hash** it prints with the checksum on the download page.
Upper or lower case doesn't matter. Every character must match.

**If they don't match, stop.** Delete the file, download it again, and if it
still doesn't match, contact Doc Chain support. Do not install it.

You can also check it with Command Prompt:
`certutil -hashfile DocChainPrintAgent-0.1.0-x64.msi SHA256`

## 3. Install it, past Windows' warnings

### Why Windows warns you

Windows trusts installers carrying a *code-signing certificate*: a digital
signature from a company that a certificate authority has checked. The print
agent doesn't have one yet, so Windows can't tell who published it and shows
warnings. The warnings mean "unknown publisher", not "something is wrong with
this file". Step 2 already did what the signature would do: it proved the file
is the one Doc Chain published. Doc Chain will sign the installer once it has a
certificate, and these warnings will go away.

### What you will see

1. Double-click the installer. **Microsoft Defender SmartScreen** may show
   *"Windows protected your PC"*. Click **More info**. Check that the app is
   *DocChainPrintAgent-0.1.0-x64.msi* and the publisher is *Unknown publisher*.
   Then click **Run anyway**.
2. The installer opens. Read the notice, tick **I accept**, and click
   **Install**.
3. Windows asks *"Do you want to allow this app from an unknown publisher to
   make changes to your device?"* with **Verified publisher: Unknown**. Click
   **Yes**. (The program name may be a random string such as `4f2a1c.msi`.
   That's normal for an unsigned installer.)
4. When it finishes, leave **Open the print agent to set it up** ticked and
   click **Finish**.

**Smart App Control.** On some new Windows 11 computers, *Smart App Control*
is turned on, and it blocks unsigned apps with no *Run anyway* option. You can
check under **Windows Security > App & browser control > Smart App Control**.
If it is on, install the agent on a different computer for now. Turning Smart
App Control off can't be undone without reinstalling Windows, so we don't ask
you to. The same applies if your IT department blocks unsigned software:
ask them to approve the file by its checksum.

**Skipping the SmartScreen step.** Windows marks downloaded files, and
SmartScreen checks only marked files. After the checksum matches, you can
remove the mark, and step 3.1 won't appear:

```powershell
Unblock-File "$HOME\Downloads\DocChainPrintAgent-0.1.0-x64.msi"
```

**Installing on many computers.** IT can install it silently, without the
SmartScreen prompt, from an administrator command line, Intune or Group
Policy. A silent install writes no settings. Set each computer up afterwards
in the tray app (step 4), or with `docchain-print-agent setup` in an
administrator command prompt. To install:

```
msiexec /i DocChainPrintAgent-0.1.0-x64.msi /qn
```

## 4. Connect it to Doc Chain

The tray app opens (it also lives in the notification area, next to the
clock).

1. Click **Change settings…** and approve the administrator prompt.
2. Enter your Doc Chain address and paste the print agent key, then click
   **Test connection**.
3. Add your printers. **Find network printers** lists the printers that answer
   on your network. Click **Add** next to each one Doc Chain should use, then
   **Check printer**.
4. Optional: **Print test page** prints one page, to show the printer works.
5. Click **Save**.

Back in Doc Chain, the agent appears under **Printing > Print agents** as
online, with its printers.

## What gets installed

| What | Where |
| --- | --- |
| The agent, as the Windows service *Doc Chain print agent* (`DocChainPrintAgent`), running as LOCAL SERVICE | `C:\Program Files\DocChain\PrintAgent` |
| The tray app, started when anyone signs in (each person can turn that off under **Settings** in the tray) | Same folder; Start menu: *Doc Chain print agent* |
| Settings and the key (the key encrypted with Windows' DPAPI), readable only by the service and administrators | `C:\ProgramData\DocChain\PrintAgent` |

**Updates.** Once a day, the agent asks Doc Chain for a newer version and
installs it itself, but only one signed with Doc Chain's update key: a file
anyone else changed or made is refused. If your organization must approve each
new version first, turn off **Install updates automatically** in the settings;
an administrator then installs a new version with
`docchain-print-agent update install`, or by installing the new MSI over the
old one.

To remove it, use **Settings > Apps > Installed apps > Doc Chain print agent >
Uninstall**. The settings folder stays, so reinstalling picks them up. Delete
the folder to remove the key too.

## Building it yourself

If you'd rather not run a prebuilt installer, you can read the agent's source
code and build the installer from it yourself. See
[Building from source](README.md#building-from-source) in the README.
