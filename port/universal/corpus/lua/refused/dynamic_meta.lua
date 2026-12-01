local function bad_lua(x)
    local fn_dyn = loadstring("return 42")
    local tbl = setmetatable({}, {})
    return x
end
