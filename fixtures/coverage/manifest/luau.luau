-- The public surface is the table this module returns.
local Kernel = {}

function Kernel.open(path)
    return path
end

function Kernel.close()
end

Kernel.wait = function()
end

Kernel["spawn"] = function()
end

local function hidden()
end

return Kernel
