package com.stellarcompact.engine.validation;

import com.stellarcompact.engine.hash.StateHasher;
import com.stellarcompact.engine.state.BuildingType;
import com.stellarcompact.engine.state.TechProgress;
import com.stellarcompact.engine.state.TechStatus;
import com.stellarcompact.engine.state.TreatyType;
import java.util.List;
import java.util.Map;

/** Dumps canonical hashes of the validation test fixtures (lives in their package: they are package-private). */
public final class ValidationFixturesDump {
    public static void dump() {
        p("FIX_V_BASE", Fixtures.baseState());
        p("FIX_V_WAR", Fixtures.baseStateAtWar(Fixtures.BETA, Fixtures.ALPHA));
        p("FIX_V_EXPLORED", Fixtures.baseStateWithExplored(Fixtures.SYS_NEUTRAL));
        p("FIX_V_OFFER", Fixtures.baseStateWithOffer(Fixtures.offer(Fixtures.OFFER_1, Fixtures.BETA, Fixtures.BETA, 3L)));
        p("FIX_V_CUSTOM", Fixtures.baseState(
                Map.of(Fixtures.TREATY_1, Fixtures.activeTreaty(TreatyType.NON_AGGRESSION, Fixtures.ALPHA, Fixtures.BETA)),
                new com.stellarcompact.engine.state.ResourceBundle(1, 2, 3, 4, 5),
                Map.of(Fixtures.TECH_DRIVE, new TechProgress(Fixtures.TECH_DRIVE, TechStatus.UNLOCKED, 0)),
                List.of(Fixtures.activeBuilding(0, BuildingType.MINE))));
        p("FIX_V_PROPOSED", Fixtures.proposedTreaty(TreatyType.ALLIANCE, Fixtures.ALPHA, Fixtures.BETA));
        p("FIX_V_PROFILE", Fixtures.profile());
    }

    private static void p(String label, Object value) {
        System.out.println(label + " " + StateHasher.sha256Hex(value));
    }
}
