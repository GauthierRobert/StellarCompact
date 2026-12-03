package com.stellarcompact.engine.replay;

import com.stellarcompact.engine.config.BalanceProfile;
import com.stellarcompact.engine.map.LaneNetwork;
import com.stellarcompact.engine.resolve.SubmittedAction;
import com.stellarcompact.engine.state.GameState;

import java.util.List;
import java.util.Map;

/** Public window onto the package-private golden replay scenario, for ResolverReferenceDump. */
public final class ReplayScenarioAccess {
    private ReplayScenarioAccess() {
    }

    public static long seed() {
        return ReplayScenario.SEED;
    }

    public static int ticks() {
        return ReplayScenario.TICKS;
    }

    public static GameState initialState() {
        return ReplayScenario.initialState();
    }

    public static Map<Long, List<SubmittedAction>> actionLog() {
        return ReplayScenario.actionLog();
    }

    public static BalanceProfile profile() {
        return ReplayScenario.profile();
    }

    public static LaneNetwork lanes() {
        return ReplayScenario.lanes();
    }
}
