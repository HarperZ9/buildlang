-- Open-Source Torture Case 4: Box2D Sequential Contact Impulse & Baumgarte Step (Lua 5.4)
-- Clamps normal impulse >= 0 across sequential solver iterations without GC jitter.

function box2d_solve_impulse(penetration, rel_vel, iterations)
    local impulse_acc = 0
    local v = rel_vel
    local it = 0
    while it < iterations do
        local bias = penetration * 2 - v
        if bias > 0 then
            impulse_acc = impulse_acc + bias
            v = v + bias
        end
        it = it + 1
    end
    return impulse_acc
end
