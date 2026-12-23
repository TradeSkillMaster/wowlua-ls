---@meta _

-- Functions Blizzard's API documentation leaves out and whose wiki page lists fewer
-- returns or parameters than the clients have. Correct calls, Blizzard's own included,
-- were flagged as `unbalanced-assignments` or `redundant-parameter`.
--
-- Each entry is the wiki's signature plus what Blizzard's UI source reads from or passes
-- to the function (MoP Classic 5.5.4, and retail where it still uses it). The additions
-- are optional: one signature serves every flavor, and not all of them have each value.
-- Two functions return different values at the same position per flavor; those entries
-- name both. Remove an entry once its wiki page has the full signature.

-- Classic still has First Aid sixth. Forever returns seven values.
---[Documentation](https://warcraft.wiki.gg/wiki/API:GetProfessions)
---@return number prof1
---@return number prof2
---@return number archaeology
---@return number fishing
---@return number cooking
---@return number? firstAid
---@return number? secondary5
function GetProfessions() end

---[Documentation](https://warcraft.wiki.gg/wiki/API:GetSpellTabInfo)
---@param tabIndex number
---@return string name
---@return string texture
---@return number offset
---@return number numSlots
---@return boolean isGuild
---@return number offspecID
---@return boolean? shouldHide
---@return number? specID
function GetSpellTabInfo(tabIndex) end

---[Documentation](https://warcraft.wiki.gg/wiki/API:GetSpellTexture)
---@param spell any
---@return number icon
---@return number? originalIcon
---@overload fun(index: any, bookType: any): number, number?
function GetSpellTexture(spell) end

-- The last value is an item ID on Classic and an item link on retail.
---[Documentation](https://warcraft.wiki.gg/wiki/API:GetInboxHeaderInfo)
---@param index number
---@return string packageIcon
---@return string stationeryIcon
---@return string sender
---@return string subject
---@return number money
---@return number CODAmount
---@return number daysLeft
---@return number hasItem
---@return boolean wasRead
---@return boolean wasReturned
---@return boolean textCreated
---@return boolean canReply
---@return boolean isGM
---@return number? firstItemQuantity
---@return number|string? firstItemIDOrLink
function GetInboxHeaderInfo(index) end

---[Documentation](https://warcraft.wiki.gg/wiki/API:GetInboxItem)
---@param index number
---@param itemIndex number
---@return string name
---@return number itemID
---@return string texture
---@return number count
---@return number quality
---@return boolean canUse
---@return boolean? isCurrency
function GetInboxItem(index, itemIndex) end

---[Documentation](https://warcraft.wiki.gg/wiki/API:GetTradePlayerItemInfo)
---@param id number
---@return string name
---@return number texture
---@return number numItems
---@return Enum.ItemQuality quality
---@return string enchantment
---@return boolean canLoseTransmog
---@return boolean? isBound
---@return number? itemID
function GetTradePlayerItemInfo(id) end

---[Documentation](https://warcraft.wiki.gg/wiki/API:GetTradeTargetItemInfo)
---@param index number
---@return string name
---@return string texture
---@return number quantity
---@return number quality
---@return number isUsable
---@return string enchant
---@return number? itemID
function GetTradeTargetItemInfo(index) end

---[Documentation](https://warcraft.wiki.gg/wiki/API:GetMasterLootCandidate)
---@param slot number
---@param index number
---@return string candidate
---@return string? class
---@return string? className
function GetMasterLootCandidate(slot, index) end

---[Documentation](https://warcraft.wiki.gg/wiki/API:GetLFGProposal)
---@return boolean proposalExists
---@return number id
---@return number typeID
---@return number subtypeID
---@return string name
---@return string texture
---@return string role
---@return boolean hasResponded
---@return number totalEncounters
---@return number completedEncounters
---@return number numMembers
---@return boolean isLeader
---@return boolean isHoliday
---@return number proposalCategory
---@return boolean? isSilent
function GetLFGProposal() end

-- Blizzard's Classic code reads `asGroup` 13th and the long description 15th.
---[Documentation](https://warcraft.wiki.gg/wiki/API:GetBattlefieldStatus)
---@param index number
---@return string status
---@return string? mapName
---@return number teamSize
---@return boolean registeredMatch
---@return boolean suspendedQueue
---@return string? queueType
---@return string? gameType
---@return string? role
---@return boolean? asGroup
---@return string? shortDescription
---@return string? longDescription
---@return boolean isSoloQueue
---@return any asGroupClassic
---@return any
---@return any longDescriptionClassic
function GetBattlefieldStatus(index) end

-- Retail reads fifteen values; Classic has the conquest cap eighth and the team size twelfth.
---[Documentation](https://warcraft.wiki.gg/wiki/API:GetPersonalRatedInfo)
---@param index number
---@return number rating
---@return number seasonBest
---@return number weeklyBest
---@return number seasonPlayed
---@return number seasonWon
---@return number weeklyPlayed
---@return number weeklyWon
---@return number lastWeeksBestOrCap
---@return boolean? hasWon
---@return number? pvpTier
---@return number? ranking
---@return number? roundsSeasonPlayedOrTeamSize
---@return number? roundsSeasonWon
---@return number? roundsWeeklyPlayed
---@return number? roundsWeeklyWon
function GetPersonalRatedInfo(index) end

---[Documentation](https://warcraft.wiki.gg/wiki/API:GetGlyphInfo)
---@param index number
---@return string name
---@return number glyphType
---@return boolean isKnown
---@return number icon
---@return number glyphID
---@return string glyphLink
---@return string? subText
function GetGlyphInfo(index) end

-- The wiki leaves out `spellID`, the eighth value.
---[Documentation](https://warcraft.wiki.gg/wiki/API:GetArtifactInfoByRace)
---@param raceIndex number
---@param artifactIndex number
---@return string artifactName
---@return string artifactDescription
---@return number artifactRarity
---@return string artifactIcon
---@return string hoverDescription
---@return number keystoneCount
---@return string bgTexture
---@return number spellID
---@return number firstCompletionTime
---@return number? completionCount
function GetArtifactInfoByRace(raceIndex, artifactIndex) end

-- The three functions share a wiki page and their returns.
---[Documentation](https://warcraft.wiki.gg/wiki/API:BNGetFriendGameAccountInfo)
---@param friendIndex number
---@param accountIndex? number
---@return boolean hasFocus
---@return string characterName
---@return string client
---@return string realmName
---@return number realmID
---@return string faction
---@return string race
---@return string class
---@return string guild
---@return string zoneName
---@return string level
---@return string gameText
---@return string broadcastText
---@return number broadcastTime
---@return boolean canSoR
---@return number toonID
---@return number bnetIDAccount
---@return boolean isGameAFK
---@return boolean isGameBusy
---@return string? guid
---@return number? wowProjectID
---@return string? realmDisplayName
function BNGetFriendGameAccountInfo(friendIndex, accountIndex) end

---[Documentation](https://warcraft.wiki.gg/wiki/API:BNGetFriendGameAccountInfo)
---@param bnetIDGameAccount number
---@return boolean hasFocus
---@return string characterName
---@return string client
---@return string realmName
---@return number realmID
---@return string faction
---@return string race
---@return string class
---@return string guild
---@return string zoneName
---@return string level
---@return string gameText
---@return string broadcastText
---@return number broadcastTime
---@return boolean canSoR
---@return number toonID
---@return number bnetIDAccount
---@return boolean isGameAFK
---@return boolean isGameBusy
---@return string? guid
---@return number? wowProjectID
---@return string? realmDisplayName
function BNGetGameAccountInfo(bnetIDGameAccount) end

---[Documentation](https://warcraft.wiki.gg/wiki/API:BNGetFriendGameAccountInfo)
---@param guid string
---@return boolean hasFocus
---@return string characterName
---@return string client
---@return string realmName
---@return number realmID
---@return string faction
---@return string race
---@return string class
---@return string guild
---@return string zoneName
---@return string level
---@return string gameText
---@return string broadcastText
---@return number broadcastTime
---@return boolean canSoR
---@return number toonID
---@return number bnetIDAccount
---@return boolean isGameAFK
---@return boolean isGameBusy
---@return string? guid
---@return number? wowProjectID
---@return string? realmDisplayName
function BNGetGameAccountInfoByGUID(guid) end

---[Documentation](https://warcraft.wiki.gg/wiki/API:C_LootHistory.GetItem)
---@param itemIdx any
---@return number rollID
---@return string itemLink
---@return number numPlayers
---@return boolean isDone
---@return number winnerIdx
---@return boolean isMasterLoot
---@return boolean? isCurrency
function C_LootHistory.GetItem(itemIdx) end

---[Documentation](https://warcraft.wiki.gg/wiki/API:C_PetBattles.GetAuraInfo)
---@param petOwner number
---@param petIndex number
---@param auraIndex number
---@return number auraID
---@return number instanceID
---@return number turnsRemaining
---@return boolean isBuff
---@return number? casterOwner
---@return number? casterIndex
function C_PetBattles.GetAuraInfo(petOwner, petIndex, auraIndex) end

---[Documentation](https://warcraft.wiki.gg/wiki/API:C_PetBattles.IsTrapAvailable)
---@return boolean usable
---@return number? trapErr
function C_PetBattles.IsTrapAvailable() end

---[Documentation](https://warcraft.wiki.gg/wiki/API:C_PetBattles.StartPVPDuel)
---@param unit? UnitToken
---@param exactMatch? boolean
function C_PetBattles.StartPVPDuel(unit, exactMatch) end

---[Documentation](https://warcraft.wiki.gg/wiki/API:GetBattlefieldEstimatedWaitTime)
---@param index? number
---@return number waitTime
function GetBattlefieldEstimatedWaitTime(index) end

-- Blizzard passes a boolean second, whose meaning isn't documented.
---[Documentation](https://warcraft.wiki.gg/wiki/API:GetArchaeologyRaceInfo)
---@param raceIndex number
---@param flag? boolean
---@return string raceName
---@return number raceTexture
---@return number raceItemID
---@return number numFragmentsCollected
---@return number numFragmentsRequired
---@return number maxFragments
function GetArchaeologyRaceInfo(raceIndex, flag) end

---[Documentation](https://warcraft.wiki.gg/wiki/API:GetNumCompletedAchievements)
---@param guildOnly? boolean
---@return number total
---@return number completed
function GetNumCompletedAchievements(guildOnly) end

---[Documentation](https://warcraft.wiki.gg/wiki/API:GetGlyphSocketInfo)
---@param socketID number
---@param talentGroup? number
---@param isInspect? boolean
---@param unit? UnitToken
---@return boolean enabled
---@return number glyphType
---@return number glyphIndex
---@return number? glyphSpellID
---@return number? iconFile
---@return number glyphID
function GetGlyphSocketInfo(socketID, talentGroup, isInspect, unit) end

---[Documentation](https://warcraft.wiki.gg/wiki/API:GetBindingKey)
---@param command string
---@param bindingMode? number
---@param bindingContext? Enum.BindingContext
---@return string ...
function GetBindingKey(command, bindingMode, bindingContext) end

---[Documentation](https://warcraft.wiki.gg/wiki/API:GetBindingAction)
---@param binding string
---@param checkOverride? boolean|number
---@param bindingContext? Enum.BindingContext
---@return string action
function GetBindingAction(binding, checkOverride, bindingContext) end

---[Documentation](https://warcraft.wiki.gg/wiki/API:PetAttack)
---@param target? string
function PetAttack(target) end

---[Documentation](https://warcraft.wiki.gg/wiki/API:RunMacro)
---@param name number|string
---@param button? string
function RunMacro(name, button) end

---[Documentation](https://warcraft.wiki.gg/wiki/API:UseInventoryItem)
---@param slot number
---@param target? string
function UseInventoryItem(slot, target) end

---@class GameTooltip
local GameTooltip = {}

-- On Classic these return the pet's data for a caged battle pet, whose tooltip is a frame
-- of its own.

---[Documentation](https://warcraft.wiki.gg/wiki/API_GameTooltip_SetBagItem)
---@return boolean hasCooldown
---@return number repairCost
---@return number? speciesID
---@return number? level
---@return number? breedQuality
---@return number? maxHealth
---@return number? power
---@return number? speed
---@return string? name
function GameTooltip:SetBagItem(bag, slot) end

---[Documentation](https://warcraft.wiki.gg/wiki/API_GameTooltip_SetInboxItem)
---@param index number
---@param attachmentIndex? number
---@return boolean? hasCooldown
---@return number? speciesID
---@return number? level
---@return number? breedQuality
---@return number? maxHealth
---@return number? power
---@return number? speed
---@return string? name
function GameTooltip:SetInboxItem(index, attachmentIndex) end

---[Documentation](https://warcraft.wiki.gg/wiki/API_GameTooltip_SetSendMailItem)
---@param attachmentIndex? number
---@return boolean? hasCooldown
---@return number? speciesID
---@return number? level
---@return number? breedQuality
---@return number? maxHealth
---@return number? power
---@return number? speed
---@return string? name
function GameTooltip:SetSendMailItem(attachmentIndex) end
