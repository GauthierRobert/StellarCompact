package com.stellarcompact.engine.resolve;

import com.fasterxml.jackson.databind.JsonNode;
import com.fasterxml.jackson.databind.ObjectMapper;
import com.fasterxml.jackson.databind.json.JsonMapper;
import com.fasterxml.jackson.databind.node.ArrayNode;
import com.fasterxml.jackson.databind.node.ObjectNode;
import com.fasterxml.jackson.datatype.jdk8.Jdk8Module;
import com.stellarcompact.engine.action.Action;
import com.stellarcompact.engine.action.AttackTarget;
import com.stellarcompact.engine.action.BlockadeTarget;
import com.stellarcompact.engine.action.EspionageOperation;
import com.stellarcompact.engine.action.UnknownAction;
import com.stellarcompact.engine.config.BalanceProfile;
import com.stellarcompact.engine.config.BalanceProfileLoader;
import com.stellarcompact.engine.hash.StateHasher;
import com.stellarcompact.engine.map.LaneNetwork;
import com.stellarcompact.engine.replay.ReplayScenarioAccess;
import com.stellarcompact.engine.state.ActiveSystem;
import com.stellarcompact.engine.state.Biome;
import com.stellarcompact.engine.state.Building;
import com.stellarcompact.engine.state.BuildingStatus;
import com.stellarcompact.engine.state.BuildingType;
import com.stellarcompact.engine.state.Coords;
import com.stellarcompact.engine.state.Faction;
import com.stellarcompact.engine.state.FactionId;
import com.stellarcompact.engine.state.Fleet;
import com.stellarcompact.engine.state.FleetId;
import com.stellarcompact.engine.state.FleetStance;
import com.stellarcompact.engine.state.GameState;
import com.stellarcompact.engine.state.GameStatus;
import com.stellarcompact.engine.state.MarketOrder;
import com.stellarcompact.engine.state.MarketOrderId;
import com.stellarcompact.engine.state.MarketSide;
import com.stellarcompact.engine.state.OrderStatus;
import com.stellarcompact.engine.state.PhysicalResource;
import com.stellarcompact.engine.state.Planet;
import com.stellarcompact.engine.state.PlanetId;
import com.stellarcompact.engine.state.ResourceBundle;
import com.stellarcompact.engine.state.Route;
import com.stellarcompact.engine.state.RouteId;
import com.stellarcompact.engine.state.RouteKind;
import com.stellarcompact.engine.state.RouteStatus;
import com.stellarcompact.engine.state.Ship;
import com.stellarcompact.engine.state.SystemId;
import com.stellarcompact.engine.state.TechId;
import com.stellarcompact.engine.state.TechProgress;
import com.stellarcompact.engine.state.TechStatus;
import com.stellarcompact.engine.state.Treaty;
import com.stellarcompact.engine.state.TreatyId;
import com.stellarcompact.engine.state.TreatyStatus;
import com.stellarcompact.engine.state.TreatyType;
import com.stellarcompact.engine.validation.ActionValidator;

import java.io.PrintWriter;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.security.MessageDigest;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.HashSet;
import java.util.HexFormat;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.Set;
import java.util.SplittableRandom;
import java.util.TreeMap;
import java.util.TreeSet;

/**
 * Records what the ORIGINAL resolver does, for the Rust port to reproduce exactly:
 *
 * <ul>
 *   <li>{@code resolver_replay_reference.txt} - the golden replay scenario
 *       (ReplayScenario + the ReplayHarness loop): per-tick state hash and events.</li>
 *   <li>{@code resolver_differential_<name>.jsonl} - generated matches: a header
 *       (profile JSON, lanes, initial state) then one line per tick with the
 *       injected entities, the exact action batch, the resolved state hash, the
 *       events, and the result of every sub-resolution applied on its own to the
 *       tick's starting state.</li>
 * </ul>
 *
 * Lives in the resolver's package: the sub-resolutions are package-private.
 * Usage: {@code ResolverReferenceDump <balance dir> <output dir>}.
 */
public final class ResolverReferenceDump {
    static final ObjectMapper M = JsonMapper.builder().addModule(new Jdk8Module()).build();
    /** JSON arrays that are sets in the state (iteration order varies between JVM runs). */
    static final Set<String> SET_FIELDS = Set.of("revealedIntel", "exploredSystems", "wars");
    static boolean POOR;
    static final String[] VICTORY_KINDS =
            {"DOMINATION", "ECONOMIC", "DIPLOMATIC", "SURVIVAL", "WONDER", "ASCENSION"};

    public static void main(String[] args) throws Exception {
        Path balance = Path.of(args[0]);
        Path out = Path.of(args[1]);
        replay(out.resolve("resolver_replay_reference.txt"));

        String small = Files.readString(balance.resolve("small-default.json"));
        String large = Files.readString(balance.resolve("large-persistent.json"));
        differential(out, "small", small, 0x5EEDC0DE01L, 6, 18, 200);
        differential(out, "large", large, -7_046_029_254_386_353_131L, 8, 30, 200);
        differential(out, "skirmish", skirmishProfile(small), 987_654_321_012_345L, 5, 14, 200);
        POOR = true; // empty treasuries, crowded planets: deficits, attrition, decline
        differential(out, "famine", small, 0x0FA417E5L, 5, 14, 200);
    }

    // ===== golden replay ======================================================

    private static void replay(Path file) throws Exception {
        try (PrintWriter w = new PrintWriter(Files.newBufferedWriter(file, StandardCharsets.UTF_8))) {
            replayRun(w, "golden", ReplayScenarioAccess.seed());
            replayRun(w, "flipped", ReplayScenarioAccess.seed() ^ 1L);
        }
    }

    private static void replayRun(PrintWriter w, String name, long seed) {
        GameState state = ReplayScenarioAccess.initialState();
        Map<Long, List<SubmittedAction>> log = ReplayScenarioAccess.actionLog();
        BalanceProfile profile = ReplayScenarioAccess.profile();
        LaneNetwork lanes = ReplayScenarioAccess.lanes();
        w.println("SCENARIO " + name + " " + seed + " " + ReplayScenarioAccess.ticks());
        w.println("INIT " + StateHasher.sha256Hex(state));
        for (int i = 0; i < ReplayScenarioAccess.ticks(); i++) {
            long tick = state.tick();
            ResolveResult r = Resolver.resolveResult(
                    state, log.getOrDefault(tick, List.of()), profile, seed, lanes);
            w.println("TICK " + i + " " + StateHasher.sha256Hex(r.state()));
            for (PublicEvent e : r.events()) {
                w.println("EVENT " + i + " " + StateHasher.canonical(e));
            }
            state = r.state().withTick(tick + 1);
        }
        w.println("FINAL " + StateHasher.sha256Hex(state));
    }

    // ===== generated differential matches =====================================

    /** small-default with awkward (non-dyadic) numbers and the rarer rule branches switched on. */
    private static String skirmishProfile(String smallJson) throws Exception {
        ObjectNode root = (ObjectNode) M.readTree(smallJson);
        root.put("name", "skirmish");
        ObjectNode victory = (ObjectNode) root.get("victory");
        victory.put("active", "ECONOMIC");
        ((ObjectNode) victory.get("economic")).put("influenceTarget", 5000.0).put("orTopForTicks", 150);
        victory.put("hardTickLimit", 190);
        ObjectNode production = (ObjectNode) root.get("production");
        production.put("mineSoftCapPerPlanet", 1).put("mineTaperFactor", 0.37)
                .put("energyBrownoutFactor", 0.61);
        ObjectNode combat = (ObjectNode) root.get("combat");
        ArrayNode band = combat.putArray("varianceBand");
        band.add(0.33).add(0.71);
        combat.put("defensePlatformBonus", 1.7).put("occupationLoyaltyPenalty", 0.3)
                .put("warExhaustionPerLoss", 0.7);
        ((ObjectNode) root.get("movement")).put("energyCostPerLaneTick", 1.3);
        ObjectNode market = (ObjectNode) root.get("market");
        market.put("blockadeThroughputFactor", 0.63).put("raidStealFraction", 0.37)
                .put("routeInfluencePerVolume", 0.013);
        ObjectNode population = (ObjectNode) root.get("population");
        population.put("growthPerFoodSurplus", 0.07).put("declinePerFoodDeficit", 0.13)
                .put("productionPerPop", 0.3);
        ObjectNode influence = (ObjectNode) root.get("influence");
        influence.put("decayRate", 0.07).put("perTradeVolume", 0.11).put("perActiveTreaty", 0.7);
        return M.writeValueAsString(root);
    }

    private static void differential(Path out, String name, String profileJson, long seed,
                                     int factionCount, int systemCount, int ticks) throws Exception {
        BalanceProfile profile = BalanceProfileLoader.parse(profileJson);
        BalanceProfile[] byVictory = new BalanceProfile[VICTORY_KINDS.length];
        for (int i = 0; i < VICTORY_KINDS.length; i++) {
            ObjectNode root = (ObjectNode) M.readTree(profileJson);
            ((ObjectNode) root.get("victory")).put("active", VICTORY_KINDS[i]);
            byVictory[i] = BalanceProfileLoader.parse(M.writeValueAsString(root));
        }
        SplittableRandom rnd = new SplittableRandom(seed);
        Gen gen = new Gen(rnd, profile, factionCount, systemCount);
        GameState state = gen.world(seed, profile);
        LaneNetwork lanes = gen.lanes;
        Map<String, Integer> eventStats = new TreeMap<>();
        int kept = 0;
        int keptRejected = 0;

        Path file = out.resolve("resolver_differential_" + name + ".jsonl");
        try (PrintWriter w = new PrintWriter(Files.newBufferedWriter(file, StandardCharsets.UTF_8))) {
            ObjectNode header = M.createObjectNode();
            header.put("name", name);
            header.put("seed", seed);
            header.put("ticks", ticks);
            header.put("profileJson", profileJson);
            ArrayNode laneArr = header.putArray("lanes");
            for (Object[] lane : gen.laneList) {
                laneArr.addArray().add((String) lane[0]).add((String) lane[1]).add((Integer) lane[2]);
            }
            header.set("state", stable(M.valueToTree(state)));
            header.put("initHash", StateHasher.sha256Hex(state));
            w.println(M.writeValueAsString(header));

            for (int i = 0; i < ticks; i++) {
                long tick = state.tick();
                ObjectNode line = M.createObjectNode();
                line.put("t", tick);

                // World events between ticks: new orders, fleets and routes.
                Gen.Injection inj = gen.inject(state);
                ObjectNode injNode = line.putObject("inject");
                injNode.set("fleets", M.valueToTree(inj.fleets));
                injNode.set("orders", M.valueToTree(inj.orders));
                injNode.set("routes", M.valueToTree(inj.routes));
                for (Fleet f : inj.fleets) {
                    state = state.withFleet(f);
                }
                for (Route r : inj.routes) {
                    state = state.withRoute(r);
                }
                if (!inj.orders.isEmpty()) {
                    Map<MarketOrderId, MarketOrder> book = new LinkedHashMap<>(state.marketOrders());
                    for (MarketOrder o : inj.orders) {
                        book.put(o.id(), o);
                    }
                    state = state.withMarketOrders(book);
                }

                // The tick's batch: mostly validator-accepted actions, plus some rejected
                // ones the resolver must shrug off.
                List<SubmittedAction> accepted = new ArrayList<>();
                List<SubmittedAction> batch = new ArrayList<>();
                for (SubmittedAction sa : gen.batch(state)) {
                    boolean ok = ActionValidator.validate(state, sa.actor(), sa.action(), profile, lanes)
                            .isValid();
                    if (ok) {
                        accepted.add(sa);
                        batch.add(sa);
                    } else if (rnd.nextInt(5) == 0) {
                        batch.add(sa);
                    }
                }
                ResolveResult result;
                try {
                    result = Resolver.resolveResult(state, batch, profile, seed, lanes);
                } catch (RuntimeException e) {
                    // The original throws on some inputs the validator rejects; the
                    // resolver contract only covers validated actions.
                    batch = accepted;
                    result = Resolver.resolveResult(state, batch, profile, seed, lanes);
                }
                kept += batch.size();
                keptRejected += batch.size() - accepted.size();
                line.set("batch", M.valueToTree(batch));
                line.put("hash", StateHasher.sha256Hex(result.state()));
                ArrayNode ev = line.putArray("events");
                for (PublicEvent e : result.events()) {
                    ev.add(StateHasher.canonical(e));
                    eventStats.merge(e.type(), 1, Integer::sum);
                }
                ArrayNode sub = line.putArray("sub");
                for (String s : subResolutions(state, batch, profile, byVictory, seed, lanes)) {
                    sub.add(s);
                }
                w.println(M.writeValueAsString(line));
                state = result.state().withTick(tick + 1);
            }
        }
        System.err.println(name + ": actions=" + kept + " (validator-rejected kept: " + keptRejected
                + ") status=" + state.status() + " fleets=" + state.fleets().size()
                + " orders=" + state.marketOrders().size() + " treaties=" + state.treaties().size()
                + " wars=" + state.wars().size() + " events=" + eventStats);
    }

    // ===== every sub-resolution, on its own, from the tick's starting state ====

    private static List<String> subResolutions(GameState s, List<SubmittedAction> batch,
                                               BalanceProfile profile, BalanceProfile[] byVictory,
                                               long seed, LaneNetwork lanes) throws Exception {
        long tick = s.tick();
        List<SubmittedAction> ordered = new ArrayList<>();
        for (SubmittedAction sa : batch) {
            if (sa.step() != null) {
                ordered.add(sa);
            }
        }
        ordered.sort(Resolver.ORDER);
        List<String> out = new ArrayList<>();

        {   // 0: diplomacy
            SpendLedger l = new SpendLedger();
            List<PublicEvent> ev = new ArrayList<>();
            GameState r = DiplomacyResolution.resolve(
                    s, slice(ordered, ResolutionStep.DIPLOMATIC_STATE), tick, profile, l, ev);
            out.add(digest(settle(r, l), ev, ""));
        }
        {   // 1: espionage
            SpendLedger l = new SpendLedger();
            GameState r = EspionageResolution.resolve(
                    s, slice(ordered, ResolutionStep.ESPIONAGE), seed, tick, profile, l);
            out.add(digest(settle(r, l), List.of(), ""));
        }
        GameState moved;
        List<PendingBattle> battles;
        {   // 2: movement (launches, then the sweep)
            SpendLedger l = new SpendLedger();
            GameState r = s;
            for (SubmittedAction sa : slice(ordered, ResolutionStep.MOVEMENT)) {
                if (sa.action() instanceof Action.MoveFleet mv) {
                    r = MovementResolution.launch(r, sa.actor(), mv, lanes, profile, l);
                }
            }
            MovementResolution.AdvanceResult adv = MovementResolution.advance(r, lanes, profile);
            moved = adv.state();
            battles = adv.battles();
            StringBuilder extra = new StringBuilder();
            for (PendingBattle b : battles) {
                extra.append(b.battleId()).append('|').append(b.contestedLaneA().value()).append('|')
                        .append(b.contestedLaneB().value()).append('|').append(b.movingFleet().value())
                        .append('|').append(b.movingOwner().value()).append('|')
                        .append(b.interceptor().value()).append('|')
                        .append(b.interceptorOwner().value()).append(';');
            }
            out.add(digest(settle(moved, l), List.of(), extra.toString()));
        }
        {   // 3: combat (this tick's interceptions on the moved state, then the attacks)
            List<PublicEvent> ev = new ArrayList<>();
            GameState r = moved;
            for (PendingBattle b : battles) {
                r = CombatResolution.resolveInterception(r, b, seed, tick, profile, ev);
            }
            r = CombatResolution.resolve(r, slice(ordered, ResolutionStep.COMBAT), seed, tick, profile, ev);
            out.add(digest(r, ev, ""));
        }
        {   // 4: combat on the starting state
            List<PublicEvent> ev = new ArrayList<>();
            GameState r = CombatResolution.resolve(
                    s, slice(ordered, ResolutionStep.COMBAT), seed, tick, profile, ev);
            out.add(digest(r, ev, ""));
        }
        {   // 5: interdiction
            SpendLedger l = new SpendLedger();
            List<PublicEvent> ev = new ArrayList<>();
            GameState r = InterdictionResolution.resolve(
                    s, slice(ordered, ResolutionStep.INTERDICTION), seed, tick, profile, l, ev);
            out.add(digest(settle(r, l), ev, ""));
        }
        {   // 6: development (begins, then the sweep)
            SpendLedger l = new SpendLedger();
            List<PublicEvent> ev = new ArrayList<>();
            GameState r = s;
            for (SubmittedAction sa : slice(ordered, ResolutionStep.DEVELOPMENT)) {
                if (sa.action() instanceof Action.Build b) {
                    r = DevelopmentResolution.beginBuild(r, sa.actor(), b, profile, l);
                } else if (sa.action() instanceof Action.Research re) {
                    r = DevelopmentResolution.beginResearch(r, sa.actor(), re, profile, l);
                } else if (sa.action() instanceof Action.Terraform t) {
                    r = DevelopmentResolution.beginTerraform(r, sa.actor(), t, profile);
                }
            }
            r = DevelopmentResolution.advance(r, profile, tick, ev);
            out.add(digest(settle(r, l), ev, ""));
        }
        {   // 7: market
            SpendLedger l = new SpendLedger();
            GameState r = MarketResolution.resolve(s, profile, l);
            out.add(digest(settle(r, l), List.of(), ""));
        }
        {   // 8: economy
            SpendLedger l = new SpendLedger();
            GameState r = EconomyResolution.resolve(s, profile, l);
            out.add(digest(settle(r, l), List.of(), ""));
        }
        {   // 9: influence
            out.add(digest(InfluenceResolution.resolve(s, profile), List.of(), ""));
        }
        // 10..15: victory under every condition kind (on a RUNNING copy of the state).
        GameState running = s.status() == GameStatus.RUNNING ? s : withStatus(s, GameStatus.RUNNING);
        for (BalanceProfile p : byVictory) {
            List<PublicEvent> ev = new ArrayList<>();
            GameState r = VictoryEvaluation.evaluate(running, p, ev);
            StringBuilder extra = new StringBuilder();
            for (Scoring.FactionScore fs : Scoring.rank(s, p)) {
                extra.append(fs.faction().value()).append('=').append(fs.score()).append(';');
            }
            out.add(digest(r, ev, extra.toString()));
        }
        return out;
    }

    /** Sorts object keys and set-valued arrays so the dump is byte-stable across JVM runs. */
    private static JsonNode stable(JsonNode node) {
        if (node instanceof ObjectNode obj) {
            for (String name : SET_FIELDS) {
                if (obj.get(name) instanceof ArrayNode arr) {
                    List<JsonNode> items = new ArrayList<>();
                    arr.forEach(items::add);
                    items.sort(Comparator.comparing(JsonNode::toString));
                    arr.removeAll();
                    arr.addAll(items);
                }
            }
            // Object keys too: the state's maps iterate in a per-run order.
            TreeMap<String, JsonNode> fields = new TreeMap<>();
            obj.fields().forEachRemaining(e -> fields.put(e.getKey(), stable(e.getValue())));
            obj.removeAll();
            obj.setAll(fields);
        } else if (node instanceof ArrayNode arr) {
            arr.forEach(ResolverReferenceDump::stable);
        }
        return node;
    }

    private static GameState withStatus(GameState s, GameStatus status) {
        return new GameState(s.gameSeed(), s.tick(), status, s.balanceProfileName(),
                s.balanceProfileVersion(), s.factions(), s.systems(), s.fleets(), s.treaties(),
                s.routes(), s.marketOrders(), s.wars());
    }

    private static List<SubmittedAction> slice(List<SubmittedAction> ordered, ResolutionStep step) {
        List<SubmittedAction> out = new ArrayList<>();
        for (SubmittedAction sa : ordered) {
            if (sa.step() == step) {
                out.add(sa);
            }
        }
        return out;
    }

    private static GameState settle(GameState state, SpendLedger ledger) {
        if (ledger.isEmpty()) {
            return state;
        }
        GameState next = state;
        for (FactionId id : ledger.touched()) {
            Faction faction = state.factions().get(id);
            if (faction == null) {
                continue;
            }
            ResourceBundle settled = ledger.settle(id, faction.stockpiles());
            if (!settled.equals(faction.stockpiles())) {
                next = next.withFaction(faction.withStockpiles(settled));
            }
        }
        return next;
    }

    /** First 16 hex digits of SHA-256(canonical state, then one line per event, then extra). */
    private static String digest(GameState state, List<PublicEvent> events, String extra)
            throws Exception {
        StringBuilder sb = new StringBuilder(StateHasher.canonical(state));
        for (PublicEvent e : events) {
            sb.append('\n').append(StateHasher.canonical(e));
        }
        sb.append('\n').append(extra);
        byte[] d = MessageDigest.getInstance("SHA-256")
                .digest(sb.toString().getBytes(StandardCharsets.UTF_8));
        return HexFormat.of().formatHex(d).substring(0, 16);
    }

    // ===== the seeded world / batch generator ==================================

    private static final class Gen {
        record Injection(List<Fleet> fleets, List<MarketOrder> orders, List<Route> routes) {
        }

        final SplittableRandom rnd;
        final List<FactionId> factions = new ArrayList<>();
        final List<SystemId> systems = new ArrayList<>();
        final List<String> techIds;
        final List<String> shipSpecs;
        final Map<String, List<SystemId>> neighbours = new TreeMap<>();
        final List<Object[]> laneList = new ArrayList<>();
        LaneNetwork lanes;
        int serial;

        Gen(SplittableRandom rnd, BalanceProfile profile, int factionCount, int systemCount) {
            this.rnd = rnd;
            for (int i = 0; i < factionCount; i++) {
                factions.add(new FactionId(String.format("f%02d", i)));
            }
            for (int i = 0; i < systemCount; i++) {
                systems.add(new SystemId(String.format("s%03d", i)));
            }
            techIds = new ArrayList<>(new TreeSet<>(profile.tech().costs().keySet()));
            shipSpecs = new ArrayList<>(new TreeSet<>(profile.combat().tierMultipliers().keySet()));
        }

        <T> T pick(List<T> list) {
            return list.get(rnd.nextInt(list.size()));
        }

        boolean chance(int percent) {
            return rnd.nextInt(100) < percent;
        }

        double tenths(int lo, int hi) {
            return rnd.nextInt(lo, hi) / 10.0;
        }

        ResourceBundle bundle(int max) {
            return new ResourceBundle(tenths(0, max * 10), tenths(0, max * 10), tenths(0, max * 10),
                    tenths(0, max * 10), 0.0);
        }

        // ----- world ----------------------------------------------------------

        GameState world(long seed, BalanceProfile profile) {
            // Lanes: a ring plus random chords, lengths 1..3.
            LaneNetwork.Builder b = LaneNetwork.builder();
            Set<String> seen = new HashSet<>();
            int n = systems.size();
            for (int i = 0; i < n; i++) {
                lane(b, seen, i, (i + 1) % n, 1 + rnd.nextInt(3));
            }
            for (int i = 0; i < n / 2; i++) {
                lane(b, seen, rnd.nextInt(n), rnd.nextInt(n), 1 + rnd.nextInt(3));
            }
            lanes = b.build();
            for (List<SystemId> l : neighbours.values()) {
                l.sort(Comparator.comparing(SystemId::value));
            }

            Map<FactionId, Faction> fs = new LinkedHashMap<>();
            for (FactionId id : factions) {
                Map<TechId, TechProgress> tech = new LinkedHashMap<>();
                int techCount = rnd.nextInt(5);
                for (int i = 0; i < techCount; i++) {
                    TechId t = new TechId(pick(techIds));
                    tech.put(t, chance(60)
                            ? new TechProgress(t, TechStatus.UNLOCKED, 0)
                            : new TechProgress(t, TechStatus.RESEARCHING, rnd.nextInt(3)));
                }
                Set<FactionId> intel = new HashSet<>();
                if (chance(30)) {
                    intel.add(pick(factions));
                }
                Set<SystemId> explored = new HashSet<>();
                int exploredCount = rnd.nextInt(4);
                for (int i = 0; i < exploredCount; i++) {
                    explored.add(pick(systems));
                }
                fs.put(id, new Faction(id, "Sovereign " + id.value(), rnd.nextInt(-40, 41) / 4.0,
                        POOR
                                ? new ResourceBundle(tenths(0, 400), tenths(0, 400), tenths(0, 400),
                                        tenths(0, 400), tenths(0, 400))
                                : new ResourceBundle(tenths(2000, 30000), tenths(2000, 30000),
                                        tenths(2000, 30000), tenths(500, 8000), tenths(0, 3000)),
                        tech, intel, explored));
            }

            Map<SystemId, ActiveSystem> ss = new LinkedHashMap<>();
            for (int i = 0; i < n; i++) {
                SystemId id = systems.get(i);
                Optional<FactionId> owner;
                if (i < factions.size() * 2) {
                    owner = Optional.of(factions.get(i % factions.size()));
                } else if (chance(45)) {
                    owner = Optional.of(pick(factions));
                } else {
                    owner = Optional.empty();
                }
                List<Planet> planets = new ArrayList<>();
                int planetCount = 1 + rnd.nextInt(3);
                long pop = 0;
                for (int p = 0; p < planetCount; p++) {
                    int slots = 3 + rnd.nextInt(6);
                    List<Building> buildings = new ArrayList<>();
                    for (int slot = 0; slot < slots; slot++) {
                        if (!chance(45)) {
                            continue;
                        }
                        BuildingType type = chance(4)
                                ? BuildingType.values()[rnd.nextInt(BuildingType.values().length)]
                                : BuildingType.values()[rnd.nextInt(9)];
                        buildings.add(chance(80)
                                ? new Building(slot, type, BuildingStatus.ACTIVE, 0)
                                : new Building(slot, type, BuildingStatus.UNDER_CONSTRUCTION,
                                        rnd.nextInt(3)));
                    }
                    long planetPop = owner.isPresent() ? rnd.nextInt(POOR ? 40 : 9) : 0;
                    pop += planetPop;
                    planets.add(new Planet(new PlanetId("p" + id.value().substring(1) + "-" + p),
                            Biome.values()[rnd.nextInt(Biome.values().length)], slots, planetPop,
                            buildings));
                }
                ss.put(id, new ActiveSystem(id, "System " + id.value(),
                        new Coords((i * 3L) % 17, (i * 7L) % 13), owner, planets, pop,
                        rnd.nextInt(40, 101) / 100.0));
            }

            Map<FleetId, Fleet> fl = new LinkedHashMap<>();
            for (FactionId id : factions) {
                int count = 2 + rnd.nextInt(3);
                for (int i = 0; i < count; i++) {
                    Fleet f = fleet(new FleetId("fl-" + id.value() + "-" + i), id, pick(systems));
                    fl.put(f.id(), f);
                }
            }

            Map<RouteId, Route> rs = new LinkedHashMap<>();
            for (FactionId id : factions) {
                if (chance(70)) {
                    Route r = route(new RouteId("r-" + id.value()), id);
                    rs.put(r.id(), r);
                }
            }

            Map<TreatyId, Treaty> ts = new LinkedHashMap<>();
            int treatyCount = factions.size();
            for (int i = 0; i < treatyCount; i++) {
                FactionId a = pick(factions);
                FactionId c = pick(factions);
                if (a.equals(c)) {
                    continue;
                }
                TreatyId id = new TreatyId("t-init-" + i);
                TreatyType type = TreatyType.values()[rnd.nextInt(TreatyType.values().length)];
                ts.put(id, new Treaty(id, type, List.of(a, c), Map.of(), 0L,
                        chance(50) ? Long.MAX_VALUE : 20L + rnd.nextInt(120),
                        chance(55) ? TreatyStatus.ACTIVE : TreatyStatus.PROPOSED));
            }

            return new GameState(seed, 0L, GameStatus.RUNNING, profile.name(), profile.version(),
                    fs, ss, fl, ts, rs, Map.of(), Set.of());
        }

        void lane(LaneNetwork.Builder b, Set<String> seen, int i, int j, int len) {
            if (i == j) {
                return;
            }
            String key = Math.min(i, j) + ":" + Math.max(i, j);
            if (!seen.add(key)) {
                return;
            }
            SystemId a = systems.get(i);
            SystemId c = systems.get(j);
            b.addLane(a, c, len);
            laneList.add(new Object[] {a.value(), c.value(), len});
            neighbours.computeIfAbsent(a.value(), k -> new ArrayList<>()).add(c);
            neighbours.computeIfAbsent(c.value(), k -> new ArrayList<>()).add(a);
        }

        Fleet fleet(FleetId id, FactionId owner, SystemId at) {
            List<Ship> ships = new ArrayList<>();
            int kinds = 1 + rnd.nextInt(3);
            for (int i = 0; i < kinds; i++) {
                ships.add(new Ship(pick(shipSpecs), 1 + rnd.nextInt(6)));
            }
            return new Fleet(id, owner, Optional.of(at), Optional.empty(),
                    FleetStance.values()[rnd.nextInt(FleetStance.values().length)], ships);
        }

        Route route(RouteId id, FactionId owner) {
            List<PhysicalResource> res = new ArrayList<>();
            for (PhysicalResource r : PhysicalResource.values()) {
                if (chance(50)) {
                    res.add(r);
                }
            }
            return new Route(id, owner, pick(systems), pick(systems),
                    RouteKind.values()[rnd.nextInt(RouteKind.values().length)], res,
                    tenths(0, 1200), chance(85) ? RouteStatus.ACTIVE : RouteStatus.BLOCKADED);
        }

        // ----- between-tick world events ---------------------------------------

        Injection inject(GameState state) {
            long tick = state.tick();
            List<Fleet> fleets = new ArrayList<>();
            List<MarketOrder> orders = new ArrayList<>();
            List<Route> routes = new ArrayList<>();
            if (chance(55)) {
                int count = 1 + rnd.nextInt(4);
                for (int i = 0; i < count; i++) {
                    orders.add(new MarketOrder(new MarketOrderId("o-" + tick + "-" + i),
                            systems.get(rnd.nextInt(3)), pick(factions),
                            MarketSide.values()[rnd.nextInt(MarketSide.values().length)],
                            PhysicalResource.values()[rnd.nextInt(PhysicalResource.values().length)],
                            tenths(0, 600), tenths(0, 45), tick - rnd.nextInt(3),
                            tick + rnd.nextInt(6),
                            chance(12) ? Optional.of(pick(factions)) : Optional.empty(),
                            OrderStatus.OPEN));
                }
            }
            if (chance(18)) {
                FactionId owner = pick(factions);
                fleets.add(fleet(new FleetId("fl-" + tick + "-" + (serial++)), owner, pick(systems)));
            }
            if (chance(6)) {
                routes.add(route(new RouteId("r-" + tick + "-" + (serial++)), pick(factions)));
            }
            return new Injection(fleets, orders, routes);
        }

        // ----- the tick's action batch ------------------------------------------

        List<SubmittedAction> batch(GameState state) {
            List<FleetId> fleetIds = sorted(state.fleets().keySet().stream().map(FleetId::value).toList())
                    .stream().map(FleetId::new).toList();
            List<RouteId> routeIds = sorted(state.routes().keySet().stream().map(RouteId::value).toList())
                    .stream().map(RouteId::new).toList();
            List<TreatyId> treatyIds = sorted(state.treaties().keySet().stream().map(TreatyId::value).toList())
                    .stream().map(TreatyId::new).toList();
            List<MarketOrderId> orderIds = sorted(state.marketOrders().keySet().stream()
                    .map(MarketOrderId::value).toList()).stream().map(MarketOrderId::new).toList();
            List<PlanetId> planetIds = new ArrayList<>();
            Map<String, List<PlanetId>> ownPlanets = new TreeMap<>();
            for (SystemId sid : systems) {
                ActiveSystem sys = state.systems().get(sid);
                for (Planet p : sys.planets()) {
                    planetIds.add(p.id());
                    sys.owner().ifPresent(o ->
                            ownPlanets.computeIfAbsent(o.value(), k -> new ArrayList<>()).add(p.id()));
                }
            }

            List<SubmittedAction> out = new ArrayList<>();
            for (FactionId actor : factions) {
                List<FleetId> own = new ArrayList<>();
                for (FleetId fid : fleetIds) {
                    if (state.fleets().get(fid).owner().equals(actor)) {
                        own.add(fid);
                    }
                }
                int count = rnd.nextInt(7);
                for (int order = 0; order < count; order++) {
                    Action a = action(state, actor, own, fleetIds, routeIds, treatyIds, orderIds,
                            planetIds, ownPlanets.getOrDefault(actor.value(), List.of()));
                    if (a != null) {
                        out.add(new SubmittedAction(actor, a, order));
                    }
                }
            }
            // The arrival order of a batch must not matter: shuffle it.
            for (int i = out.size() - 1; i > 0; i--) {
                int j = rnd.nextInt(i + 1);
                SubmittedAction tmp = out.get(i);
                out.set(i, out.get(j));
                out.set(j, tmp);
            }
            return out;
        }

        static List<String> sorted(List<String> in) {
            List<String> out = new ArrayList<>(in);
            out.sort(null);
            return out;
        }

        FactionId other(FactionId actor) {
            return chance(4) ? actor : otherStrict(actor);
        }

        FactionId otherStrict(FactionId actor) {
            FactionId o = pick(factions);
            return o.equals(actor) ? factions.get((factions.indexOf(actor) + 1) % factions.size()) : o;
        }

        Action action(GameState state, FactionId actor, List<FleetId> own, List<FleetId> fleetIds,
                      List<RouteId> routeIds, List<TreatyId> treatyIds, List<MarketOrderId> orderIds,
                      List<PlanetId> planetIds, List<PlanetId> ownPlanets) {
            int roll = rnd.nextInt(100);
            if (roll < 4) {
                return new Action.Explore(pick(systems));
            }
            if (roll < 7) {
                return new Action.Colonize(pick(planetIds),
                        own.isEmpty() || chance(10) ? any(fleetIds, "fl-none") : pick(own));
            }
            if (roll < 17) {
                PlanetId planet = ownPlanets.isEmpty() || chance(10) ? pick(planetIds) : pick(ownPlanets);
                return new Action.Build(planet, rnd.nextInt(9),
                        chance(8) ? BuildingType.values()[rnd.nextInt(BuildingType.values().length)]
                                : BuildingType.values()[rnd.nextInt(9)]);
            }
            if (roll < 24) {
                return new Action.Research(new TechId(chance(3) ? "noSuchTech" : pick(techIds)));
            }
            if (roll < 27) {
                return new Action.Terraform(
                        ownPlanets.isEmpty() || chance(10) ? pick(planetIds) : pick(ownPlanets));
            }
            if (roll < 28) {
                return new Action.BuildFleet(pick(systems), pick(shipSpecs));
            }
            if (roll < 39) {
                if (own.isEmpty()) {
                    return null;
                }
                FleetId fid = chance(4) ? pick(fleetIds) : pick(own);
                Fleet f = state.fleets().get(fid);
                SystemId cur = f.location().orElse(pick(systems));
                List<SystemId> path = new ArrayList<>();
                int hops = 1 + rnd.nextInt(3);
                for (int i = 0; i < hops; i++) {
                    List<SystemId> next = neighbours.getOrDefault(cur.value(), List.of());
                    if (next.isEmpty()) {
                        break;
                    }
                    cur = chance(4) ? pick(systems) : pick(next);
                    path.add(cur);
                }
                if (path.isEmpty()) {
                    return null;
                }
                return new Action.MoveFleet(fid, path, path.get(path.size() - 1));
            }
            if (roll < 41) {
                return new Action.EstablishRoute(pick(systems), pick(systems),
                        RouteKind.values()[rnd.nextInt(RouteKind.values().length)],
                        List.of(PhysicalResource.values()[rnd.nextInt(PhysicalResource.values().length)]),
                        tenths(0, 900));
            }
            if (roll < 42) {
                return new Action.SendMessage(other(actor), "hello " + rnd.nextInt(1000));
            }
            if (roll < 43) {
                return new Action.ProposeTrade(other(actor), bundle(20), bundle(20),
                        chance(50) ? Optional.of(1 + rnd.nextInt(10)) : Optional.empty());
            }
            if (roll < 45) {
                MarketOrderId oid = any(orderIds, new MarketOrderId("o-none"));
                return switch (rnd.nextInt(3)) {
                    case 0 -> new Action.AcceptTrade(oid);
                    case 1 -> new Action.DeclineTrade(oid);
                    default -> new Action.WithdrawTrade(oid);
                };
            }
            if (roll < 51) {
                return new Action.ProposeTreaty(other(actor),
                        TreatyType.values()[rnd.nextInt(TreatyType.values().length)],
                        chance(20) ? Map.of("clause", "c" + rnd.nextInt(9)) : Map.of(),
                        chance(60) ? Optional.of(2 + rnd.nextInt(40)) : Optional.empty());
            }
            if (roll < 60) {
                // Prefer a treaty the actor is party to.
                List<TreatyId> mine = new ArrayList<>();
                for (TreatyId tid : treatyIds) {
                    if (state.treaties().get(tid).parties().contains(actor)) {
                        mine.add(tid);
                    }
                }
                TreatyId tid = mine.isEmpty() || chance(8)
                        ? any(treatyIds, new TreatyId("t-none")) : pick(mine);
                int which = rnd.nextInt(10);
                if (which < 6) {
                    return new Action.AcceptTreaty(tid);
                }
                return which < 8 ? new Action.DeclineTreaty(tid) : new Action.BreakTreaty(tid);
            }
            if (roll < 63) {
                return new Action.Tribute(other(actor), bundle(40));
            }
            if (roll < 64) {
                return new Action.DemandTribute(other(actor), bundle(40),
                        chance(50) ? Optional.of("or else") : Optional.empty());
            }
            if (roll < 68) {
                return new Action.DeclareWar(otherStrict(actor));
            }
            if (roll < 82) {
                if (own.isEmpty()) {
                    return null;
                }
                FleetId fid = chance(4) ? pick(fleetIds) : pick(own);
                Fleet f = state.fleets().get(fid);
                SystemId at = f.location().orElse(pick(systems));
                if (chance(50)) {
                    return new Action.Attack(fid,
                            new AttackTarget.OnSystem(chance(85) ? at : pick(systems)));
                }
                List<FleetId> here = new ArrayList<>();
                for (FleetId o : fleetIds) {
                    Fleet of = state.fleets().get(o);
                    if (!of.owner().equals(actor) && of.location().equals(Optional.of(at))) {
                        here.add(o);
                    }
                }
                return new Action.Attack(fid,
                        new AttackTarget.OnFleet(here.isEmpty() || chance(10) ? pick(fleetIds) : pick(here)));
            }
            if (roll < 85) {
                if (own.isEmpty()) {
                    return null;
                }
                FleetId fid = pick(own);
                return new Action.Blockade(fid, chance(50) && !routeIds.isEmpty()
                        ? new BlockadeTarget.OnRoute(pick(routeIds))
                        : new BlockadeTarget.OnSystem(
                                state.fleets().get(fid).location().orElse(pick(systems))));
            }
            if (roll < 90) {
                if (own.isEmpty()) {
                    return null;
                }
                return new Action.Raid(chance(5) ? pick(fleetIds) : pick(own),
                        any(routeIds, new RouteId("r-none")));
            }
            if (roll < 97) {
                return new Action.Espionage(other(actor),
                        EspionageOperation.values()[rnd.nextInt(EspionageOperation.values().length)]);
            }
            if (roll < 99) {
                return new Action.Hold();
            }
            return new UnknownAction("Mystery");
        }

        FleetId any(List<FleetId> list, String fallback) {
            return list.isEmpty() ? new FleetId(fallback) : pick(list);
        }

        <T> T any(List<T> list, T fallback) {
            return list.isEmpty() ? fallback : pick(list);
        }
    }
}
