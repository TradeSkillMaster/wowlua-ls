---@meta _
-- Pool types and factory functions with generic type parameters.
-- ObjectPool/FramePool/FramePoolCollection are FrameXML-defined (not in Blizzard's
-- APIDocumentationGenerated, Ketho's vscode-wow-api, or BlizzardInterfaceResources),
-- so they have no upstream source to fix in stub_gen.rs and live here as overrides.

-- ObjectPool<T>: a pool whose Acquire() returns T.
---@class ObjectPool<T>
local ObjectPool = {}

---Acquires an object from the pool, creating one if necessary.
---@return T
---@return boolean isNew
function ObjectPool:Acquire() end

---Releases the given object back into the pool.
---@param obj T
function ObjectPool:Release(obj) end

---Releases all active objects back into the pool.
function ObjectPool:ReleaseAll() end

---Returns the number of currently active objects in the pool.
---@return number
function ObjectPool:GetNumActive() end

---Returns an iterator over all currently active objects in the pool.
---@return fun(): T
function ObjectPool:EnumerateActive() end

---Returns an iterator over all currently inactive objects in the pool.
---@return fun(): T
function ObjectPool:EnumerateInactive() end

-- FramePool<T, Tp>: a pool whose Acquire() returns T & Tp (frame + template mixin).
-- Addon code commonly writes FramePool<Frame, SomeTemplate> (2 params) or
-- FramePool<Frame> (1 param). When Tp is omitted it resolves to any, and
-- T & any simplifies to T, which is still a useful type.
--
-- NOTE: FramePool inherits from ObjectPool<T & Tp> but all methods are re-declared
-- explicitly because the LS does not substitute generic type parameters through
-- inheritance chains (e.g. T→T&Tp from the parent), so omitting them would leave
-- Acquire/Release/Enumerate returning '?' for callers typed as FramePool<T,Tp>.
---@class FramePool<T, Tp>: ObjectPool<T & Tp>
local FramePool = {}

---Acquires a frame from the pool, creating one if necessary.
---@return T & Tp
---@return boolean isNew
function FramePool:Acquire() end

---Releases the given frame back into the pool.
---@param obj T & Tp
function FramePool:Release(obj) end

---Releases all active frames back into the pool.
function FramePool:ReleaseAll() end

---Returns the number of currently active frames in the pool.
---@return number
function FramePool:GetNumActive() end

---Returns an iterator over all currently active frames in the pool.
---@return fun(): T & Tp
function FramePool:EnumerateActive() end

---Returns an iterator over all currently inactive frames in the pool.
---@return fun(): T & Tp
function FramePool:EnumerateInactive() end

-- FramePoolCollection: returned by CreateFramePoolCollection. Its pools are keyed by
-- template (`PoolCollectionBaseMixin` in Blizzard_SharedXMLBase/Pools.lua), so Acquire,
-- GetPool and the *ByTemplate methods take the template a pool was created with.
-- GetOrCreatePool returns a typed FramePool<T, Tp> matching CreateFrame semantics.
---@class FramePoolCollection
local FramePoolCollection = {}

---Creates a new pool for the given frame type and template, adding it to the collection.
---@generic T, Tp
---@param frameType `T` | FrameType
---@param parent? any
---@param template? `Tp` | string
---@param resetFunc? function
---@param forbidden? boolean
---@param specialization? table|function
---@param capacity? number
---@return FramePool<T, Tp>
function FramePoolCollection:CreatePool(frameType, parent, template, resetFunc, forbidden, specialization, capacity) end

---Returns the pool for the given frame arguments, creating it if necessary.
---@generic T, Tp
---@param frameType `T` | FrameType
---@param parent? any
---@param template? `Tp` | string
---@param resetFunc? function
---@param forbidden? boolean
---@param specialization? table|function
---@param capacity? number
---@return FramePool<T, Tp>
---@return boolean isNew
function FramePoolCollection:GetOrCreatePool(frameType, parent, template, resetFunc, forbidden, specialization, capacity) end

---Returns the pool created for the given template, if any.
---@generic Tp
---@param template `Tp` | string
---@param specialization? table|function
---@return FramePool<Frame, Tp>?
function FramePoolCollection:GetPool(template, specialization) end

---Acquires a frame from the pool created for the given template.
---@generic Tp
---@param template `Tp` | string
---@param specialization? table|function
---@return Frame & Tp
---@return boolean isNew
function FramePoolCollection:Acquire(template, specialization) end

---Releases the given frame back into the pool it came from.
---@param obj Frame
function FramePoolCollection:Release(obj) end

---Releases all active objects in all pools back into their respective pools.
function FramePoolCollection:ReleaseAll() end

---Releases the active objects of the pool created for the given template.
---@param template string
---@param specialization? table|function
function FramePoolCollection:ReleaseAllByTemplate(template, specialization) end

---Returns the number of currently active objects across all pools.
---@return number
function FramePoolCollection:GetNumActive() end

---Returns whether the given object is active in one of the pools.
---@param obj Frame
---@return boolean
function FramePoolCollection:IsActive(obj) end

---Returns whether the given object belongs to one of the pools.
---@param obj Frame
---@return boolean
function FramePoolCollection:DoesObjectBelongToPool(obj) end

---Returns an iterator over all currently active objects across all pools.
---@return fun(): Frame
function FramePoolCollection:EnumerateActive() end

---Returns an iterator over the active objects of the pool created for the given template.
---@generic Tp
---@param template `Tp` | string
---@param specialization? table|function
---@return fun(): Frame & Tp
function FramePoolCollection:EnumerateActiveByTemplate(template, specialization) end

---Creates a new pool of objects using a custom creation function.
---@generic T
---@param createFunc fun(): T
---@param resetFunc? fun(pool: ObjectPool<T>, obj: T)
---@param capacity? number
---@return ObjectPool<T>
function CreateObjectPool(createFunc, resetFunc, capacity) end

---Creates a new pool of objects using a custom creation function (unsecured).
---@generic T
---@param createFunc fun(): T
---@param resetFunc? fun(pool: ObjectPool<T>, obj: T)
---@param capacity? number
---@return ObjectPool<T>
function CreateUnsecuredObjectPool(createFunc, resetFunc, capacity) end

-- `postCreate` runs on each new frame and commonly adds members to it, which the call
-- doesn't show: the frames of a pool given one are `any` besides, so that the other
-- members aren't reported.
---Creates a new pool of frames. Like CreateFrame, returns FramePool<T, Tp> when
---a template is provided so that Acquire() returns the frame+template intersection.
---@generic T, Tp
---@overload fun(frameType: `T`|FrameType, parent: any, template?: `Tp`|string, resetFunc?: function, forbidden?: boolean, postCreate: function|nil, capacity?: number): FramePool<T, Tp & any>
---@overload fun(frameType: `T`|FrameType, parent?: any, template: `Tp`|string, resetFunc?: function, forbidden?: boolean, postCreate?: nil, capacity?: number): FramePool<T, Tp>
---@param frameType `T` | FrameType
---@param parent? any
---@param template? `Tp` | string
---@param resetFunc? function
---@param forbidden? boolean
---@param postCreate? function
---@param capacity? number
---@return ObjectPool<T>
function CreateFramePool(frameType, parent, template, resetFunc, forbidden, postCreate, capacity) end

---Creates a new secure pool of frames.
---@generic T, Tp
---@overload fun(frameType: `T`|FrameType, parent: any, template?: `Tp`|string, resetFunc?: function, forbidden?: boolean, postCreate: function|nil, capacity?: number): FramePool<T, Tp & any>
---@overload fun(frameType: `T`|FrameType, parent?: any, template: `Tp`|string, resetFunc?: function, forbidden?: boolean, postCreate?: nil, capacity?: number): FramePool<T, Tp>
---@param frameType `T` | FrameType
---@param parent? any
---@param template? `Tp` | string
---@param resetFunc? function
---@param forbidden? boolean
---@param postCreate? function
---@param capacity? number
---@return ObjectPool<T>
function CreateSecureFramePool(frameType, parent, template, resetFunc, forbidden, postCreate, capacity) end

---Creates a new secure pool of objects.
---@generic T
---@param createFunc fun(): T
---@param resetFunc? fun(pool: ObjectPool<T>, obj: T)
---@param capacity? number
---@return ObjectPool<T>
function CreateSecureObjectPool(createFunc, resetFunc, capacity) end

---Creates a new collection of frame pools (one pool per frame type/template combination).
---@return FramePoolCollection
function CreateFramePoolCollection() end

---Creates a new secure collection of frame pools.
---@return FramePoolCollection
function CreateSecureFramePoolCollection() end

---Creates a new collection of font string pools.
---@return FramePoolCollection
function CreateFontStringPoolCollection() end

---Creates a new pool of font strings.
---@param parent Frame?
---@param layer? string
---@param subLayer? number
---@param template? string
---@param resetFunc? function
---@param capacity? number
---@return ObjectPool<FontString>
function CreateFontStringPool(parent, layer, subLayer, template, resetFunc, capacity) end

---Creates a new pool of textures.
---@param parent Frame?
---@param layer? string
---@param subLayer? number
---@param template? string
---@param resetFunc? function
---@param capacity? number
---@return ObjectPool<Texture>
function CreateTexturePool(parent, layer, subLayer, template, resetFunc, capacity) end

---Creates a new pool of mask textures.
---@param parent Frame?
---@param layer? string
---@param subLayer? number
---@param template? string
---@param resetFunc? function
---@param capacity? number
---@return ObjectPool<MaskTexture>
function CreateMaskTexturePool(parent, layer, subLayer, template, resetFunc, capacity) end

---Creates a new pool of actors.
---@param parent Frame?
---@param template? string
---@param resetFunc? function
---@param capacity? number
---@return ObjectPool<Actor>
function CreateActorPool(parent, template, resetFunc, capacity) end

-- The secure variants the aliases above name (`CreateTexturePool = CreateSecureTexturePool`)
-- and the unsecured ones (Blizzard_SharedXMLBase/Pools.lua, every client). FrameXML
-- builds them from local mixins (`ObjectPoolBaseMixin`), which carry no element type and
-- lack the methods the derived local mixins add (`ReleaseAll`), so they're declared here
-- with the generic pool types above.

---Creates a new secure pool of textures.
---@param parent Frame?
---@param layer? string
---@param subLayer? number
---@param template? string
---@param resetFunc? function
---@param capacity? number
---@return ObjectPool<Texture>
function CreateSecureTexturePool(parent, layer, subLayer, template, resetFunc, capacity) end

---Creates a new secure pool of font strings.
---@param parent Frame?
---@param layer? string
---@param subLayer? number
---@param template? string
---@param resetFunc? function
---@param capacity? number
---@return ObjectPool<FontString>
function CreateSecureFontStringPool(parent, layer, subLayer, template, resetFunc, capacity) end

---Creates a new secure pool of mask textures.
---@param parent Frame?
---@param layer? string
---@param subLayer? number
---@param template? string
---@param resetFunc? function
---@param capacity? number
---@return ObjectPool<MaskTexture>
function CreateSecureMaskTexturePool(parent, layer, subLayer, template, resetFunc, capacity) end

---Creates a new secure pool of actors.
---@param parent Frame?
---@param template? string
---@param resetFunc? function
---@param capacity? number
---@return ObjectPool<Actor>
function CreateSecureActorPool(parent, template, resetFunc, capacity) end

---Creates a new secure collection of font string pools.
---@return FramePoolCollection
function CreateSecureFontStringPoolCollection() end

---Creates a new unsecured pool of frames. Like CreateFrame, returns FramePool<T, Tp> when
---a template is provided so that Acquire() returns the frame+template intersection.
---@generic T, Tp
---@overload fun(frameType: `T`|FrameType, parent?: any, template: `Tp`|string, resetFunc?: function, capacity?: number): FramePool<T, Tp>
---@param frameType `T` | FrameType
---@param parent? any
---@param template? `Tp` | string
---@param resetFunc? function
---@param capacity? number
---@return ObjectPool<T>
function CreateUnsecuredFramePool(frameType, parent, template, resetFunc, capacity) end

---Creates a new unsecured pool of textures.
---@param parent Frame?
---@param layer? string
---@param subLayer? number
---@param template? string
---@param resetFunc? function
---@param capacity? number
---@return ObjectPool<Texture>
function CreateUnsecuredTexturePool(parent, layer, subLayer, template, resetFunc, capacity) end

---Creates a new unsecured pool of font strings.
---@param parent Frame?
---@param layer? string
---@param subLayer? number
---@param template? string
---@param resetFunc? function
---@param capacity? number
---@return ObjectPool<FontString>
function CreateUnsecuredFontStringPool(parent, layer, subLayer, template, resetFunc, capacity) end

---Creates a new unsecured pool of mask textures.
---@param parent Frame?
---@param layer? string
---@param subLayer? number
---@param template? string
---@param resetFunc? function
---@param capacity? number
---@return ObjectPool<MaskTexture>
function CreateUnsecuredMaskTexturePool(parent, layer, subLayer, template, resetFunc, capacity) end

---Creates a new unsecured pool of the regions `createFunc` returns.
---@generic T
---@param template? string
---@param createFunc fun(): T
---@param resetFunc? fun(pool: ObjectPool<T>, obj: T)
---@param capacity? number
---@return ObjectPool<T>
function CreateUnsecuredRegionPoolInstance(template, createFunc, resetFunc, capacity) end

---Creates a new unsecured collection of frame pools.
---@return FramePoolCollection
function CreateUnsecuredFramePoolCollection() end
