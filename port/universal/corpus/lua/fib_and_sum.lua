-- Pure numeric Lua kernel
local function fib(n)
    if n <= 1 then
        return n
    end
    local a = 0
    local b = 1
    for i = 2, n do
        local nxt = a + b
        a = b
        b = nxt
    end
    return b
end

local function weighted_odd_sum(limit)
    local total = 0
    for k = 1, limit, 2 do
        if k == 5 then
            total = total + k * 10
        elseif k > 5 then
            total = total + k * 2
        else
            total = total + k
        end
    end
    return total
end

local function main()
    print(fib(10))
    print(weighted_odd_sum(9))
end

main()
