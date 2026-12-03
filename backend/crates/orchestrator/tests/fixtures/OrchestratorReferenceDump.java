package com.stellarcompact.orchestrator.sovereign;

import com.fasterxml.jackson.databind.ObjectMapper;
import com.fasterxml.jackson.databind.json.JsonMapper;
import com.fasterxml.jackson.databind.node.ArrayNode;
import com.fasterxml.jackson.databind.node.ObjectNode;
import com.fasterxml.jackson.datatype.jdk8.Jdk8Module;
import com.stellarcompact.engine.action.AgentResponse;
import com.stellarcompact.engine.config.BalanceProfile;
import com.stellarcompact.engine.config.BalanceProfileLoader;
import com.stellarcompact.engine.hash.StateHasher;
import com.stellarcompact.engine.map.LaneNetwork;
import com.stellarcompact.engine.resolve.PublicEvent;
import com.stellarcompact.engine.state.ActiveSystem;
import com.stellarcompact.engine.state.Biome;
import com.stellarcompact.engine.state.Coords;
import com.stellarcompact.engine.state.Faction;
import com.stellarcompact.engine.state.FactionId;
import com.stellarcompact.engine.state.Fleet;
import com.stellarcompact.engine.state.FleetId;
import com.stellarcompact.engine.state.FleetStance;
import com.stellarcompact.engine.state.GameState;
import com.stellarcompact.engine.state.GameStatus;
import com.stellarcompact.engine.state.Planet;
import com.stellarcompact.engine.state.PlanetId;
import com.stellarcompact.engine.state.ResourceBundle;
import com.stellarcompact.engine.state.Ship;
import com.stellarcompact.engine.state.SystemId;
import com.stellarcompact.galaxy.gen.Cell;
import com.stellarcompact.galaxy.gen.Lane;
import com.stellarcompact.galaxy.gen.LaneGraph;
import com.stellarcompact.galaxy.gen.LaneGraphGenerator;
import com.stellarcompact.galaxy.gen.Star;
import com.stellarcompact.galaxy.gen.StarFieldGenerator;
import com.stellarcompact.orchestrator.match.HeadlessMatchRunner;
import com.stellarcompact.orchestrator.match.MatchRecord;
import com.stellarcompact.orchestrator.match.MatchReplay;
import com.stellarcompact.orchestrator.promotion.PromotionService;
import com.stellarcompact.orchestrator.promotion.SystemAddress;

import java.io.IOException;
import java.io.OutputStreamWriter;
import java.io.Writer;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.Set;
import java.util.TreeMap;
import java.util.zip.GZIPOutputStream;

/**
 * Dumps reference matches from the ORIGINAL Java orchestrator (real
 * HeadlessMatchRunner + WorldViewBuilder + scripted bots + ActionValidator +
 * Resolver). One gzip'd JSON-lines file per scenario:
 *
 * <pre>
 * {"kind":"header", name, profile, maxTicks, bots:[{faction,kind}], lanes:[[a,b,len]],
 *  adjacency:{sys:[sys..]}, initialState}
 * {"kind":"tick", tick, state (pre-tick snapshot), seats:[{faction, view, response, plan}],
 *  batch, stateHash, events (public wire form)}                                   (one per resolved tick)
 * {"kind":"end", outcome, tickCount, finalState, finalStateHash}
 * </pre>
 *
 * The Rust tests (crates/orchestrator/tests/jvm_parity.rs) assert, tick by tick,
 * that the Rust fog builder produces the same view JSON, the Rust bots the same
 * response (and plan memory), the Rust validator the same batch and the Rust
 * resolver the same state hash. Lives in the sovereign package to read the
 * package-private ScriptedSovereign plan memory. Regenerate with
 * regen_java_reference.sh.
 */
public final class OrchestratorReferenceDump {

    static final ObjectMapper M = JsonMapper.builder().addModule(new Jdk8Module()).build();

    /** Records every (view, response, plan-after) a wrapped bot sees/produces. */
    static final class Recording implements Sovereign {
        final Sovereign inner;
        final List<ObjectNode> calls = new ArrayList<>();

        Recording(Sovereign inner) {
            this.inner = inner;
        }

        @Override
        public FactionId factionId() {
            return inner.factionId();
        }

        @Override
        public AgentResponse decide(WorldView view) {
            AgentResponse response = inner.decide(view);
            ObjectNode n = M.createObjectNode();
            n.put("faction", inner.factionId().value());
            n.set("view", M.valueToTree(view));
            n.set("response", M.valueToTree(response));
            if (inner instanceof ScriptedSovereign s) {
                ObjectNode plan = M.createObjectNode();
                plan.put("phase", s.plan().phase().name());
                if (s.plan().coloniseTarget().isPresent()) {
                    plan.put("coloniseTarget", s.plan().coloniseTarget().get().value());
                } else {
                    plan.putNull("coloniseTarget");
                }
                n.set("plan", plan);
            } else {
                n.putNull("plan");
            }
            calls.add(n);
            return response;
        }
    }

    record Scenario(String name, GameState initial, LaneNetwork lanes, List<Object[]> laneCalls,
                    Map<SystemId, List<SystemId>> adjacency, Map<FactionId, String> bots,
                    int maxTicks) {
    }

    /** A LaneNetwork builder that remembers its addLane calls, in order, for the header. */
    static final class Lanes {
        final LaneNetwork.Builder builder = LaneNetwork.builder();
        final List<Object[]> calls = new ArrayList<>();

        void add(SystemId a, SystemId b, int lengthTicks) {
            builder.addLane(a, b, lengthTicks);
            calls.add(new Object[] {a.value(), b.value(), lengthTicks});
        }

        LaneNetwork build() {
            return builder.build();
        }
    }

    static BalanceProfile profile;

    public static void main(String[] args) throws IOException {
        Path balanceDir = Path.of(args[0]);
        Path outDir = Path.of(args[1]);
        profile = BalanceProfileLoader.parse(Files.readString(balanceDir.resolve("small-default.json")));

        List<Scenario> scenarios = List.of(
                galaxyPair("galaxy2_scripted", 0x57E11A2C0FFEEL,
                        bots("alpha", "scripted", "beta", "scripted"), 160),
                galaxyPair("galaxy2_scripted_vs_aggressive", 0x0DDBA11C0DEL,
                        bots("alpha", "scripted", "beta", "aggressive"), 160),
                galaxyChain("galaxy3_scripted", 0x3A9E27C0FFEE3L, 4,
                        bots("alpha", "scripted", "beta", "scripted", "gamma", "scripted"), 200),
                frontier("frontier3_scripted", 0x5EEDF00D5L, 4,
                        bots("alpha", "scripted", "beta", "scripted", "gamma", "scripted"), 180),
                frontier("frontier4_mixed", 0x7A11E57F0CA1L, 5,
                        bots("alpha", "scripted", "beta", "aggressive", "delta", "aggressive",
                                "gamma", "scripted"), 180),
                frontier("frontier3_mixed", 0x1234ABCD9876L, 4,
                        bots("alpha", "aggressive", "beta", "scripted", "gamma", "scripted"), 150),
                duel("duel_aggressive", 0xC0FFEE_BA771E5L, 30));
        for (Scenario s : scenarios) {
            dump(s, outDir.resolve(s.name() + ".jsonl.gz"));
        }
    }

    static Map<FactionId, String> bots(String... pairs) {
        Map<FactionId, String> out = new LinkedHashMap<>();
        for (int i = 0; i < pairs.length; i += 2) {
            out.put(new FactionId(pairs[i]), pairs[i + 1]);
        }
        return out;
    }

    static void dump(Scenario s, Path out) throws IOException {
        List<Recording> recs = new ArrayList<>();
        for (var e : s.bots().entrySet()) {
            Sovereign bot = switch (e.getValue()) {
                case "scripted" -> new ScriptedSovereign(e.getKey());
                case "aggressive" -> new AggressiveScriptedSovereign(e.getKey());
                default -> throw new IllegalArgumentException(e.getValue());
            };
            recs.add(new Recording(bot));
        }
        SystemAdjacency adjacency = SystemAdjacency.of(s.adjacency());
        MatchRecord record = HeadlessMatchRunner.run(
                s.initial(), List.copyOf(recs), profile, s.lanes(), adjacency, s.maxTicks());
        MatchReplay replay = MatchReplay.build(record, s.initial(), profile, s.lanes());

        List<Recording> ordered = new ArrayList<>(recs);
        ordered.sort(Comparator.comparing(r -> r.factionId().value()));

        try (Writer w = new OutputStreamWriter(
                new GZIPOutputStream(Files.newOutputStream(out)), StandardCharsets.UTF_8)) {
            ObjectNode header = M.createObjectNode();
            header.put("kind", "header");
            header.put("name", s.name());
            header.put("profile", profile.name());
            header.put("maxTicks", s.maxTicks());
            ArrayNode bots = header.putArray("bots");
            for (var e : s.bots().entrySet()) {
                ObjectNode b = bots.addObject();
                b.put("faction", e.getKey().value());
                b.put("kind", e.getValue());
            }
            ArrayNode lanes = header.putArray("lanes");
            for (Object[] call : s.laneCalls()) {
                ArrayNode lane = lanes.addArray();
                lane.add((String) call[0]);
                lane.add((String) call[1]);
                lane.add((Integer) call[2]);
            }
            ObjectNode adj = header.putObject("adjacency");
            for (var e : new TreeMap<>(asStrings(s.adjacency())).entrySet()) {
                ArrayNode list = adj.putArray(e.getKey());
                e.getValue().forEach(list::add);
            }
            header.set("initialState", M.valueToTree(s.initial()));
            w.write(M.writeValueAsString(header));
            w.write('\n');

            GameState pre = s.initial();
            for (int i = 0; i < record.tickCount(); i++) {
                MatchRecord.TickRecord t = record.ticks().get(i);
                ObjectNode line = M.createObjectNode();
                line.put("kind", "tick");
                line.put("tick", t.tick());
                line.set("state", M.valueToTree(pre));
                ArrayNode seats = line.putArray("seats");
                for (Recording r : ordered) {
                    seats.add(r.calls.get(i));
                }
                line.set("batch", M.valueToTree(t.actions()));
                line.put("stateHash", t.stateHash());
                line.set("events", events(t.events()));
                w.write(M.writeValueAsString(line));
                w.write('\n');
                GameState post = replay.frames().get(i).state();
                pre = post.status() == GameStatus.CONCLUDED ? post : post.withTick(t.tick() + 1);
            }
            ObjectNode end = M.createObjectNode();
            end.put("kind", "end");
            end.put("outcome", record.outcome().name());
            end.put("tickCount", record.tickCount());
            end.set("finalState", M.valueToTree(record.finalState()));
            end.put("finalStateHash", StateHasher.sha256Hex(record.finalState()));
            w.write(M.writeValueAsString(end));
            w.write('\n');
        }
        Map<String, Integer> mix = new TreeMap<>();
        Map<String, Integer> events = new TreeMap<>();
        for (MatchRecord.TickRecord t : record.ticks()) {
            t.actions().forEach(a -> mix.merge(a.action().getClass().getSimpleName(), 1, Integer::sum));
            t.events().forEach(e -> events.merge(e.type(), 1, Integer::sum));
        }
        System.err.println(s.name() + ": " + record.outcome() + " after " + record.tickCount()
                + " ticks; actions " + mix + "; events " + events);
    }

    /** Events in the public wire form: {type, parties, systemId?, tick, techId?}. */
    static ArrayNode events(List<PublicEvent> events) {
        ArrayNode out = M.createArrayNode();
        for (PublicEvent e : events) {
            ObjectNode n = out.addObject();
            n.put("type", e.type());
            ArrayNode parties = n.putArray("parties");
            e.parties().forEach(p -> parties.add(p.value()));
            e.systemId().ifPresent(sys -> n.put("systemId", sys.value()));
            n.put("tick", e.tick());
            if (e instanceof PublicEvent.TechUnlocked t) {
                n.put("techId", t.techId());
            }
        }
        return out;
    }

    static Map<String, List<String>> asStrings(Map<SystemId, List<SystemId>> adjacency) {
        Map<String, List<String>> out = new TreeMap<>();
        for (var e : adjacency.entrySet()) {
            out.put(e.getKey().value(), e.getValue().stream().map(SystemId::value).toList());
        }
        return out;
    }

    // ---- scenario construction -------------------------------------------------------

    static List<Star> regionStars(long seed, int cellMax) {
        List<Star> stars = new ArrayList<>();
        for (int cx = 0; cx <= cellMax; cx++) {
            for (int cy = 0; cy <= cellMax; cy++) {
                stars.addAll(StarFieldGenerator.generate(seed, new Cell(cx, cy)));
            }
        }
        stars.sort(Comparator.comparingLong(Star::id));
        return stars;
    }

    static int hops(LaneGraph graph, long from, long to, int limit) {
        if (from == to) {
            return 0;
        }
        Map<Long, Integer> seen = new LinkedHashMap<>();
        List<Long> frontier = new ArrayList<>();
        seen.put(from, 0);
        frontier.add(from);
        while (!frontier.isEmpty()) {
            List<Long> next = new ArrayList<>();
            for (long node : frontier) {
                int d = seen.get(node);
                if (d >= limit) {
                    continue;
                }
                for (long nb : graph.neighbours(node)) {
                    if (nb == to) {
                        return d + 1;
                    }
                    if (!seen.containsKey(nb)) {
                        seen.put(nb, d + 1);
                        next.add(nb);
                    }
                }
            }
            frontier = next;
        }
        return limit;
    }

    /** Homes at least two hops apart (first-fit over ascending star id), padded if sparse. */
    static List<Long> homes(LaneGraph graph, int count) {
        List<Long> ids = new ArrayList<>(graph.starIds());
        ids.sort(Comparator.naturalOrder());
        List<Long> homes = new ArrayList<>();
        homes.add(ids.get(0));
        for (long candidate : ids) {
            if (homes.size() == count) {
                break;
            }
            if (homes.contains(candidate)) {
                continue;
            }
            boolean farEnough = homes.stream().allMatch(h -> hops(graph, h, candidate, 2) >= 2);
            if (farEnough) {
                homes.add(candidate);
            }
        }
        for (long candidate : ids) {
            if (homes.size() == count) {
                break;
            }
            if (!homes.contains(candidate)) {
                homes.add(candidate);
            }
        }
        return homes;
    }

    static ResourceBundle rich() {
        return new ResourceBundle(5000, 5000, 5000, 5000, 100);
    }

    static Faction faction(FactionId id) {
        return new Faction(id, "Sovereign-" + id.value(), 0.0, rich(), Map.of());
    }

    static Fleet fleet(String id, FactionId owner, SystemId at, FleetStance stance, String spec, int n) {
        return new Fleet(new FleetId(id), owner, Optional.of(at), Optional.empty(), stance,
                List.of(new Ship(spec, n)));
    }

    static ActiveSystem emptyNeutral(SystemId id) {
        return new ActiveSystem(id, "neutral-" + id.value(), new Coords(id.value().length(), 7),
                Optional.empty(), List.of(), 0L, 1.0);
    }

    static GameState state(long seed, Map<FactionId, Faction> factions,
                           Map<SystemId, ActiveSystem> systems, Map<FleetId, Fleet> fleets) {
        return new GameState(seed, 0L, GameStatus.RUNNING, "small-default", 1,
                factions, systems, fleets, Map.of(), Map.of(), Map.of(), Set.of());
    }

    static Map<SystemId, List<SystemId>> adjacencyOf(GameState state, LaneNetwork lanes) {
        Map<SystemId, List<SystemId>> adj = new LinkedHashMap<>();
        for (SystemId id : state.systems().keySet()) {
            adj.put(id, lanes.neighbours(id));
        }
        return adj;
    }

    /** The GalaxyMatchScenario shape: two promoted homes, one planet-less neutral each. */
    static Scenario galaxyPair(String name, long seed, Map<FactionId, String> bots, int maxTicks) {
        return galaxyChain(name, seed, 2, bots, maxTicks);
    }

    /** The ThreeAgentHourMatchTest shape generalised to N seats. */
    static Scenario galaxyChain(String name, long seed, int cellMax, Map<FactionId, String> bots,
                                int maxTicks) {
        LaneGraph graph = LaneGraphGenerator.generate(seed, regionStars(seed, cellMax));
        List<FactionId> seats = new ArrayList<>(bots.keySet());
        List<Long> homes = homes(graph, seats.size());
        List<SystemId> homeIds = homes.stream().map(SystemAddress::toSystemId).toList();
        PromotionService promotion = new PromotionService();

        Map<FactionId, Faction> factions = new LinkedHashMap<>();
        Map<SystemId, ActiveSystem> systems = new LinkedHashMap<>();
        Map<FleetId, Fleet> fleets = new LinkedHashMap<>();
        Lanes builder = new Lanes();
        for (Lane lane : graph.lanes()) {
            SystemId a = SystemAddress.toSystemId(lane.a());
            SystemId b = SystemAddress.toSystemId(lane.b());
            if (homeIds.contains(a) && homeIds.contains(b)) {
                builder.add(a, b, lane.lengthTicks());
            }
        }
        for (int i = 0; i + 1 < homes.size(); i++) {
            int len = Math.max(1, hops(graph, homes.get(i), homes.get(i + 1), 8));
            builder.add(homeIds.get(i), homeIds.get(i + 1), len);
        }
        for (int i = 0; i < seats.size(); i++) {
            FactionId id = seats.get(i);
            SystemId home = homeIds.get(i);
            factions.put(id, faction(id));
            systems.put(home, promotion.promote(seed, home, id));
            SystemId nb = new SystemId("neutral-near-" + id.value());
            systems.put(nb, emptyNeutral(nb));
            builder.add(home, nb, 1);
            Fleet f = fleet("fleet-" + id.value(), id, home, FleetStance.BALANCED, "scout", 1);
            fleets.put(f.id(), f);
        }
        GameState initial = state(seed, factions, systems, fleets);
        LaneNetwork lanes = builder.build();
        return new Scenario(name, initial, lanes, builder.calls, adjacencyOf(initial, lanes), bots, maxTicks);
    }

    /**
     * A richer frontier: promoted homes, every lane-neighbour star of a home promoted as a
     * NEUTRAL system with its real planet roster, all natural lanes among the active set,
     * a scout at each home and a freighter parked at the home's lowest-id neutral neighbour
     * (so the Colonise rung fires).
     */
    static Scenario frontier(String name, long seed, int cellMax, Map<FactionId, String> bots,
                             int maxTicks) {
        LaneGraph graph = LaneGraphGenerator.generate(seed, regionStars(seed, cellMax));
        List<FactionId> seats = new ArrayList<>(bots.keySet());
        List<Long> homes = homes(graph, seats.size());
        List<SystemId> homeIds = homes.stream().map(SystemAddress::toSystemId).toList();
        PromotionService promotion = new PromotionService();

        Map<FactionId, Faction> factions = new LinkedHashMap<>();
        Map<SystemId, ActiveSystem> systems = new LinkedHashMap<>();
        Map<FleetId, Fleet> fleets = new LinkedHashMap<>();
        for (int i = 0; i < seats.size(); i++) {
            FactionId id = seats.get(i);
            factions.put(id, faction(id));
            systems.put(homeIds.get(i), promotion.promote(seed, homeIds.get(i), id));
        }
        for (int i = 0; i < seats.size(); i++) {
            FactionId id = seats.get(i);
            List<Long> nbs = new ArrayList<>(graph.neighbours(homes.get(i)));
            nbs.sort(Comparator.naturalOrder());
            SystemId firstNeutral = null;
            for (long nb : nbs) {
                SystemId sid = SystemAddress.toSystemId(nb);
                if (homeIds.contains(sid)) {
                    continue;
                }
                if (!systems.containsKey(sid)) {
                    ActiveSystem p = promotion.promote(seed, sid, id);
                    systems.put(sid, new ActiveSystem(p.id(), p.name(), p.coords(), Optional.empty(),
                            p.planets(), 0L, 1.0));
                }
                if (firstNeutral == null) {
                    firstNeutral = sid;
                }
            }
            Fleet scout = fleet("fleet-" + id.value(), id, homeIds.get(i), FleetStance.BALANCED,
                    "scout", 2);
            fleets.put(scout.id(), scout);
            if (firstNeutral != null) {
                Fleet colony = fleet("fleet-" + id.value() + "-colony", id, firstNeutral,
                        FleetStance.DEFENSIVE, "freighter", 1);
                fleets.put(colony.id(), colony);
            }
        }
        Lanes builder = new Lanes();
        for (Lane lane : graph.lanes()) {
            SystemId a = SystemAddress.toSystemId(lane.a());
            SystemId b = SystemAddress.toSystemId(lane.b());
            if (systems.containsKey(a) && systems.containsKey(b)) {
                builder.add(a, b, lane.lengthTicks());
            }
        }
        for (int i = 0; i + 1 < homes.size(); i++) {
            LaneNetwork partial = builder.build();
            if (!partial.adjacent(homeIds.get(i), homeIds.get(i + 1))) {
                int len = Math.max(1, hops(graph, homes.get(i), homes.get(i + 1), 8));
                builder.add(homeIds.get(i), homeIds.get(i + 1), len);
            }
        }
        GameState initial = state(seed, factions, systems, fleets);
        LaneNetwork lanes = builder.build();
        return new Scenario(name, initial, lanes, builder.calls, adjacencyOf(initial, lanes), bots, maxTicks);
    }

    /** The AggressiveMatchTest duel: war, battle, capture, elimination, victory. */
    static Scenario duel(String name, long seed, int maxTicks) {
        FactionId aggressor = new FactionId("aggressor");
        FactionId victim = new FactionId("victim");
        SystemId aHome = new SystemId("sysAggressorHome");
        SystemId vHome = new SystemId("sysVictimHome");
        Map<FactionId, Faction> factions = new LinkedHashMap<>();
        factions.put(aggressor, faction(aggressor));
        factions.put(victim, faction(victim));
        Map<SystemId, ActiveSystem> systems = new LinkedHashMap<>();
        systems.put(aHome, new ActiveSystem(aHome, "name-" + aHome.value(),
                new Coords(aHome.value().length(), 3), Optional.of(aggressor),
                List.of(new Planet(new PlanetId("planetAggressor"), Biome.TERRAN, 3, 100, List.of())),
                100, 1.0));
        systems.put(vHome, new ActiveSystem(vHome, "name-" + vHome.value(),
                new Coords(vHome.value().length(), 3), Optional.of(victim),
                List.of(new Planet(new PlanetId("planetVictim"), Biome.TERRAN, 2, 100, List.of())),
                100, 1.0));
        Map<FleetId, Fleet> fleets = new LinkedHashMap<>();
        Fleet fa = fleet("fleetAggressor", aggressor, aHome, FleetStance.AGGRESSIVE, "corvette", 12);
        Fleet fv = fleet("fleetVictim", victim, vHome, FleetStance.AGGRESSIVE, "scout", 1);
        fleets.put(fa.id(), fa);
        fleets.put(fv.id(), fv);
        GameState initial = state(seed, factions, systems, fleets);
        Lanes builder = new Lanes();
        builder.add(aHome, vHome, 1);
        LaneNetwork lanes = builder.build();
        Map<FactionId, String> bots = bots("aggressor", "aggressive", "victim", "scripted");
        return new Scenario(name, initial, lanes, builder.calls, adjacencyOf(initial, lanes), bots, maxTicks);
    }
}
