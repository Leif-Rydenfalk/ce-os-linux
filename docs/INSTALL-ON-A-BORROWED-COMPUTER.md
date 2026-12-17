# Put ce-os on one computer (SanDisk stick, 2026-12-17)

**INSTALLING ERASES THE WHOLE DISK: Windows, photos, documents, everything. There is no undo.**
Before plugging in, ask the owner: "Is there anything on this computer you want to keep? May I erase it?"
No clear yes, no install. Copy their files off first.

Needs: 64-bit Intel/AMD with UEFI, 15 GB disk, mains power, network cable or Wi-Fi password.

1. Eject the stick properly from the Mac. Plug it into the computer (off).
2. Power on, open the boot menu (F12, F9 or Esc), choose **UEFI SanDisk**. Leave the first entry to start.
3. Setup opens. Pick the **internal** disk (check size and model, never the SanDisk), choose **Erase disk**,
   read the summary, confirm. To stop, press Cancel: nothing is written before the confirm.
4. When it finishes: shut down, remove the stick, power on. Connect Wi-Fi (button **Wi-Fi**) or a cable.
5. Join: on that computer note the ID under **Foreman -> My ID**; approve the same ID on your controller
   under **Foreman -> Devices**. It has no access and gives none until you do.
6. Check: **Compute -> Test job** says "ce worker ready".

If it does not boot: choose the Safe Graphics entry; if the stick is not listed, turn Secure Boot off.

## What is and is not proven (2026-12-17)
- Checked on the stick: the six files the installer copies exist; disk choice is manual; it asks before erasing.
- **Not proven:** a boot or install of this stick as it is now; the approve step from a controller.
  Try the first computer while you can still walk away from it.
- The newer ce-os desktop layer is left OFF the stick (folder `aside-2026-12-17` on CEBOOT). Under its
  name there the installer would have erased the disk and then failed; it has also never booted.
