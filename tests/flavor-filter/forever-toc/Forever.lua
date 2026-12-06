-- Listed only in MyAddon_Camelot.toc, so this file runs on Forever alone
-- (no `.wowluarc.json`: the TOCs are the flavor signal).

-- Retail's Maw buff API is missing on Forever.
C_MawBuffs.HasAnyMawBuffs()
-- ^ diag: wrong-flavor-api

-- Forever runs the retail client, so most retail APIs are there, along with
-- its own.
PlayerGetTimerunningSeasonID()
C_SwingTimer.IsTargetWithinSwingRange(Enum.PlayerSwingType.MainHand)

-- Classic's API isn't.
AbandonQuest()
-- ^ diag: wrong-flavor-api
