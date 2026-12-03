package com.stellarcompact.engine.resolve;

import com.stellarcompact.engine.hash.StateHasher;

/** Dumps canonical hashes of the resolver test fixtures (lives in their package: they are package-private). */
public final class ResolveFixturesDump {
    public static void dump() {
        p("FIX_R_BASE", ResolveFixtures.baseState());
        p("FIX_R_PROFILE", ResolveFixtures.profile());
        p("FIX_R_COMBAT_PROFILE", ResolveFixtures.combatProfile());
        p("FIX_R_DIPLOMACY_PROFILE", ResolveFixtures.diplomacyProfile());
    }

    private static void p(String label, Object value) {
        System.out.println(label + " " + StateHasher.sha256Hex(value));
    }
}
